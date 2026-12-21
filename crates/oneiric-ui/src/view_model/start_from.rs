//! What a new thread's own worktree starts from (ADR 0022; the canvas's
//! Git & GitHub page, board 1): a new branch from the default branch, an
//! existing branch, an open pull request or an issue, picked from what the
//! daemon finds as the user types.
//!
//! The daemon does the finding and names each branch; this model keeps
//! the tab, the search, what was found for the latest search (earlier
//! answers are dropped) and what is picked, and says what the new thread
//! starts from.

use oneiric_protocol::start::{WireStartFrom, WireStartKind, WireStartPoint};

/// The picker's tabs, in the board's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartTab {
    /// A new branch from the default branch's latest.
    NewBranch,
    Branch,
    PullRequest,
    Issue,
}

impl StartTab {
    pub const ALL: [StartTab; 4] = [
        StartTab::NewBranch,
        StartTab::Branch,
        StartTab::PullRequest,
        StartTab::Issue,
    ];

    pub fn label(self) -> &'static str {
        match self {
            StartTab::NewBranch => "New branch",
            StartTab::Branch => "Existing branch",
            StartTab::PullRequest => "Pull request",
            StartTab::Issue => "Issue",
        }
    }

    /// What its search field says while empty; `None` for the tab with no
    /// search.
    pub fn placeholder(self) -> Option<&'static str> {
        match self {
            StartTab::NewBranch => None,
            StartTab::Branch => Some("Search branches"),
            StartTab::PullRequest => Some("Search open pull requests on GitHub"),
            StartTab::Issue => Some("Search open issues on GitHub"),
        }
    }

    /// What the daemon is asked to find for it. The new-branch tab asks
    /// for branches only to learn where a new branch starts.
    fn kind(self) -> WireStartKind {
        match self {
            StartTab::NewBranch | StartTab::Branch => WireStartKind::Branch,
            StartTab::PullRequest => WireStartKind::PullRequest,
            StartTab::Issue => WireStartKind::Issue,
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

/// One row of the picker's list, in the words to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRow {
    /// What it is: a branch, a pull request or an issue.
    pub kind: WireStartKind,
    /// `#12345` for an issue or pull request; `None` for a branch.
    pub number: Option<String>,
    /// The issue's or pull request's title, or the branch's name.
    pub label: String,
    /// What it is or where it is: `GitHub`, the head branch, `origin`.
    pub meta: String,
    pub selected: bool,
    /// It can be picked (a pull request from a fork cannot, yet).
    pub enabled: bool,
}

/// The fields under the list: where the worktree starts and on what
/// branch, each with a line under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartSummary {
    /// A new branch: from `from`, named `branch` (`None` until the thread
    /// has an id; the daemon names it).
    NewBranch {
        from: String,
        from_note: &'static str,
        branch: Option<String>,
        branch_note: &'static str,
    },
    /// An existing branch, checked out as it is.
    CheckOut { branch: String, note: &'static str },
    /// Nothing is picked yet.
    Nothing,
}

/// Where a new branch starts when the daemon did not say.
const ORIGIN_DEFAULT: &str = "origin's default branch";

/// The picker's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartPicker {
    tab: StartTab,
    query: String,
    /// The latest search's id; answers to earlier ones are dropped.
    search: u64,
    /// A search was sent and has not been answered.
    loading: bool,
    points: Vec<WireStartPoint>,
    /// Where a new branch starts (`origin/main`), once the daemon said.
    base: Option<String>,
    selected: Option<usize>,
    /// Why nothing could be found, in the daemon's words.
    problem: Option<String>,
    /// Put the picked issue in the first message (board 1's box, on by
    /// default).
    seed: bool,
}

impl Default for StartPicker {
    fn default() -> Self {
        Self {
            tab: StartTab::NewBranch,
            query: String::new(),
            search: 0,
            loading: false,
            points: Vec::new(),
            base: None,
            selected: None,
            problem: None,
            seed: true,
        }
    }
}

impl StartPicker {
    pub fn tab(&self) -> StartTab {
        self.tab
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    pub fn seed(&self) -> bool {
        self.seed
    }

    /// Show `tab`, with an empty search, and return the search to send at
    /// once.
    pub fn select_tab(&mut self, tab: StartTab) -> StartSearch {
        self.tab = tab;
        self.query.clear();
        self.points.clear();
        self.selected = None;
        self.next_search()
    }

    /// The search for where a new branch starts, the first time the
    /// picker is shown; `None` once it has searched.
    pub fn first_search(&mut self) -> Option<StartSearch> {
        (self.search == 0).then(|| self.select_tab(self.tab))
    }

    /// The search is now `query`; returns its generation, to send with
    /// [`Self::search_for`] once typing pauses.
    pub fn set_query(&mut self, query: &str) -> u64 {
        if query != self.query {
            self.query = query.to_owned();
            self.search += 1;
        }
        self.search
    }

    /// The search to send for generation `search`, if the query has not
    /// changed since; `None` if it has (a later one is coming).
    pub fn search_for(&mut self, search: u64) -> Option<StartSearch> {
        (search == self.search).then(|| self.send())
    }

    fn next_search(&mut self) -> StartSearch {
        self.search += 1;
        self.send()
    }

    fn send(&mut self) -> StartSearch {
        self.loading = true;
        StartSearch {
            id: self.search,
            kind: self.tab.kind(),
            query: self.query.clone(),
        }
    }

    /// What the daemon found for search `search`, or why it found
    /// nothing; an answer to an earlier search is dropped. What was
    /// picked stays picked if it was found again.
    pub fn found(
        &mut self,
        search: u64,
        found: Result<(Option<String>, Vec<WireStartPoint>), String>,
    ) {
        if search != self.search {
            return;
        }
        self.loading = false;
        match found {
            Ok((base, points)) => {
                if base.is_some() {
                    self.base = base;
                }
                let picked = self.picked().cloned();
                self.points = if self.tab == StartTab::NewBranch {
                    Vec::new()
                } else {
                    points
                };
                self.selected =
                    picked.and_then(|picked| self.points.iter().position(|point| *point == picked));
                self.problem = None;
            }
            Err(problem) => {
                self.points.clear();
                self.selected = None;
                self.problem = Some(problem);
            }
        }
    }

    /// Pick row `index`, if it can be picked.
    pub fn select(&mut self, index: usize) {
        if self.points.get(index).is_some_and(can_pick) {
            self.selected = Some(index);
        }
    }

    pub fn set_seed(&mut self, seed: bool) {
        self.seed = seed;
    }

    fn picked(&self) -> Option<&WireStartPoint> {
        self.points.get(self.selected?)
    }

    /// The list's rows.
    pub fn rows(&self) -> Vec<StartRow> {
        self.points
            .iter()
            .enumerate()
            .map(|(index, point)| {
                let (kind, number, label, meta) = match point {
                    WireStartPoint::Branch { name, local } => (
                        WireStartKind::Branch,
                        None,
                        name.clone(),
                        if *local { "local" } else { "origin" }.to_owned(),
                    ),
                    WireStartPoint::PullRequest {
                        number,
                        title,
                        branch,
                        from_fork,
                    } => (
                        WireStartKind::PullRequest,
                        Some(format!("#{number}")),
                        title.clone(),
                        if *from_fork {
                            "From a fork".to_owned()
                        } else {
                            branch.clone()
                        },
                    ),
                    WireStartPoint::Issue { number, title, .. } => (
                        WireStartKind::Issue,
                        Some(format!("#{number}")),
                        title.clone(),
                        "GitHub".to_owned(),
                    ),
                };
                StartRow {
                    kind,
                    number,
                    label,
                    meta,
                    selected: self.selected == Some(index),
                    enabled: can_pick(point),
                }
            })
            .collect()
    }

    /// What the list says when it has no rows; `None` while it has some.
    pub fn empty_text(&self) -> Option<String> {
        if !self.points.is_empty() || self.tab == StartTab::NewBranch {
            return None;
        }
        Some(match (&self.problem, self.loading) {
            (Some(problem), _) => problem.clone(),
            (None, true) => "Searching…".to_owned(),
            (None, false) => match self.tab {
                StartTab::Branch => "No branch matches.",
                StartTab::PullRequest => "No open pull request matches.",
                StartTab::Issue | StartTab::NewBranch => "No open issue matches.",
            }
            .to_owned(),
        })
    }

    /// The fields under the list.
    pub fn summary(&self) -> StartSummary {
        let from = || {
            self.base
                .clone()
                .unwrap_or_else(|| ORIGIN_DEFAULT.to_owned())
        };
        let from_note = "Fetched from origin when the thread starts";
        match (self.tab, self.picked()) {
            (StartTab::NewBranch, _) => StartSummary::NewBranch {
                from: from(),
                from_note,
                branch: None,
                branch_note: "Named after the thread.",
            },
            (StartTab::Issue, Some(WireStartPoint::Issue { branch, .. })) => {
                StartSummary::NewBranch {
                    from: from(),
                    from_note,
                    branch: Some(branch.clone()),
                    branch_note: "Named after the issue.",
                }
            }
            (_, Some(WireStartPoint::PullRequest { branch, .. })) => StartSummary::CheckOut {
                branch: branch.clone(),
                note: "Its head branch: pushing updates the pull request.",
            },
            (_, Some(WireStartPoint::Branch { name, .. })) => StartSummary::CheckOut {
                branch: name.clone(),
                note: "The branch itself, fetched from origin first.",
            },
            _ => StartSummary::Nothing,
        }
    }

    /// Whether the box that puts the issue in the first message shows.
    pub fn offers_seed(&self) -> bool {
        self.tab == StartTab::Issue
    }

    /// What the new thread starts from; `None` while its tab needs a pick.
    pub fn start(&self) -> Option<WireStartFrom> {
        if self.tab == StartTab::NewBranch {
            return Some(WireStartFrom::DefaultBranch);
        }
        Some(match self.picked()? {
            WireStartPoint::Branch { name, .. } => WireStartFrom::Branch { name: name.clone() },
            WireStartPoint::PullRequest { number, branch, .. } => WireStartFrom::PullRequest {
                number: *number,
                branch: branch.clone(),
            },
            WireStartPoint::Issue { number, title, .. } => WireStartFrom::Issue {
                base: None,
                number: *number,
                title: title.clone(),
                seed: self.seed,
            },
        })
    }

    /// The new thread's title when none is typed: the picked issue's or
    /// pull request's.
    pub fn title(&self) -> Option<String> {
        match self.picked()? {
            WireStartPoint::PullRequest { title, .. } | WireStartPoint::Issue { title, .. } => {
                Some(title.clone())
            }
            WireStartPoint::Branch { .. } => None,
        }
    }
}

/// Whether `point` can be picked: a pull request from a fork cannot yet
/// (its head is not on `origin`).
fn can_pick(point: &WireStartPoint) -> bool {
    !matches!(
        point,
        WireStartPoint::PullRequest {
            from_fork: true,
            ..
        }
    )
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

    fn pull(number: u64, from_fork: bool) -> WireStartPoint {
        WireStartPoint::PullRequest {
            number,
            title: format!("PR {number}"),
            branch: format!("pr-{number}"),
            from_fork,
        }
    }

    #[test]
    fn a_new_branch_starts_from_the_default_branch_with_nothing_to_pick() {
        let mut picker = StartPicker::default();
        assert_eq!(picker.start(), Some(WireStartFrom::DefaultBranch));
        let search = picker.select_tab(StartTab::NewBranch);
        assert_eq!(search.kind, WireStartKind::Branch);
        picker.found(
            search.id,
            Ok((
                Some("origin/main".into()),
                vec![WireStartPoint::Branch {
                    name: "main".into(),
                    local: true,
                }],
            )),
        );
        assert!(picker.rows().is_empty(), "only where it starts is wanted");
        assert_eq!(picker.empty_text(), None);
        assert_eq!(
            picker.summary(),
            StartSummary::NewBranch {
                from: "origin/main".into(),
                from_note: "Fetched from origin when the thread starts",
                branch: None,
                branch_note: "Named after the thread.",
            }
        );
    }

    #[test]
    fn an_issue_is_picked_from_the_latest_search_and_names_the_branch() {
        let mut picker = StartPicker::default();
        let first = picker.select_tab(StartTab::Issue);
        assert_eq!(
            (first.kind, first.query.as_str()),
            (WireStartKind::Issue, "")
        );
        assert_eq!(picker.start(), None, "nothing picked yet");
        assert_eq!(picker.empty_text().as_deref(), Some("Searching…"));
        let typed = picker.set_query("csv");
        // An answer to the empty search, overtaken by typing, is dropped.
        picker.found(first.id, Ok((None, vec![issue(1, "Old")])));
        assert!(picker.rows().is_empty());
        let search = picker.search_for(typed).unwrap();
        assert_eq!(search.query, "csv");
        picker.found(
            search.id,
            Ok((None, vec![issue(12345, "CSV export breaks on emoji")])),
        );
        picker.select(0);
        assert_eq!(
            picker.rows(),
            [StartRow {
                kind: WireStartKind::Issue,
                number: Some("#12345".into()),
                label: "CSV export breaks on emoji".into(),
                meta: "GitHub".into(),
                selected: true,
                enabled: true,
            }]
        );
        assert_eq!(
            picker.start(),
            Some(WireStartFrom::Issue {
                base: None,
                number: 12345,
                title: "CSV export breaks on emoji".into(),
                seed: true,
            })
        );
        assert!(matches!(
            picker.summary(),
            StartSummary::NewBranch { branch: Some(b), branch_note: "Named after the issue.", .. }
                if b == "12345-branch"
        ));
        picker.set_seed(false);
        assert!(matches!(
            picker.start(),
            Some(WireStartFrom::Issue { seed: false, .. })
        ));
        assert_eq!(
            picker.title().as_deref(),
            Some("CSV export breaks on emoji")
        );
    }

    #[test]
    fn a_search_typed_over_is_not_sent() {
        let mut picker = StartPicker::default();
        picker.select_tab(StartTab::Branch);
        let first = picker.set_query("f");
        let second = picker.set_query("fe");
        assert_eq!(picker.search_for(first), None);
        assert!(picker.search_for(second).is_some());
        assert_eq!(
            picker.set_query("fe"),
            second,
            "the same query is no new search"
        );
    }

    #[test]
    fn a_pull_request_checks_out_its_head_and_one_from_a_fork_cannot_be_picked() {
        let mut picker = StartPicker::default();
        let search = picker.select_tab(StartTab::PullRequest);
        picker.found(search.id, Ok((None, vec![pull(7, true), pull(131, false)])));
        picker.select(0);
        assert_eq!(picker.start(), None);
        assert!(!picker.rows()[0].enabled);
        assert_eq!(picker.rows()[0].meta, "From a fork");
        picker.select(1);
        assert_eq!(
            picker.start(),
            Some(WireStartFrom::PullRequest {
                number: 131,
                branch: "pr-131".into(),
            })
        );
        assert!(
            matches!(picker.summary(), StartSummary::CheckOut { branch, .. } if branch == "pr-131")
        );
        // Found again by a later search, it stays picked.
        let again = picker.set_query("PR");
        let again = picker.search_for(again).unwrap();
        picker.found(again.id, Ok((None, vec![pull(131, false)])));
        assert!(picker.rows()[0].selected);
    }

    #[test]
    fn what_could_not_be_found_says_why() {
        let mut picker = StartPicker::default();
        let search = picker.select_tab(StartTab::Issue);
        picker.found(
            search.id,
            Err("This project's origin is not on GitHub.".into()),
        );
        assert_eq!(
            picker.empty_text().as_deref(),
            Some("This project's origin is not on GitHub.")
        );
        let search = picker.select_tab(StartTab::Branch);
        picker.found(search.id, Ok((None, Vec::new())));
        assert_eq!(picker.empty_text().as_deref(), Some("No branch matches."));
    }
}
