//! The open pull requests and issues under the sidebar's threads (ADR
//! 0032; the design canvas's sidebar): those of the project of what the
//! centre shows, under "Pull requests" and "Issues", each folding.
//!
//! The daemon reads them a page at a time through the user's `gh` while
//! this window follows the project ([`OpenItemsModel::follow`]); this model
//! keeps what it sent, by project, so going back to one shows what was
//! there until it is read again, and lays it out as rows.

use std::collections::{HashMap, HashSet};

use oneiric_protocol::ProjectId;
use oneiric_protocol::github::{WireChecks, WirePullRequestState, WireReviewDecision};
use oneiric_protocol::open_items::{WireMoreItems, WireOpenItemKind, WireOpenItems};
use oneiric_protocol::pull_requests::WirePullRequestSummary;

use super::Tone;

/// The list's name.
pub const OPEN_ITEMS_LABEL: &str = "Open pull requests and issues";
/// The row that reads the next page, and what it says meanwhile.
pub const SHOW_MORE_LABEL: &str = "Show more";
pub const LOADING_MORE_LABEL: &str = "Loading…";

/// The title of `kind`'s section.
pub fn section_title(kind: WireOpenItemKind) -> &'static str {
    match kind {
        WireOpenItemKind::PullRequest => "Pull requests",
        WireOpenItemKind::Issue => "Issues",
    }
}

/// One row of the list, top to bottom; all are as tall.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenItemRow {
    /// A kind's title, how many are open in all (once known), and whether
    /// they are hidden.
    Section {
        kind: WireOpenItemKind,
        count: Option<u32>,
        collapsed: bool,
    },
    Item {
        kind: WireOpenItemKind,
        number: u64,
        title: String,
        /// A `#`, then the number.
        number_label: String,
        /// Its icon's tone; `None` for grey (an issue, a draft).
        tone: Option<Tone>,
        url: String,
    },
    /// Reads the next page of a kind; it waits while one is being read.
    More {
        kind: WireOpenItemKind,
        loading: bool,
    },
    /// Why the list may be out of date, or is not there.
    Problem(String),
}

/// What a click on an item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenedItem {
    /// It shows in the Pull requests panel.
    Panel,
    /// Open this page of GitHub's.
    Page(String),
}

/// The open items the daemon sent, and which are hidden.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenItemsModel {
    /// The project the daemon was last asked to follow.
    followed: Option<ProjectId>,
    items: HashMap<ProjectId, WireOpenItems>,
    collapsed: HashSet<WireOpenItemKind>,
}

impl OpenItemsModel {
    /// The project the daemon should follow now that `project` is shown,
    /// if that changed.
    pub fn follow(&mut self, project: Option<ProjectId>) -> Option<Option<ProjectId>> {
        if self.followed == project {
            return None;
        }
        self.followed = project;
        Some(project)
    }

    /// `project`'s open items came.
    pub fn set(&mut self, project: ProjectId, items: WireOpenItems) {
        self.items.insert(project, items);
    }

    /// The next page of `kind` was asked for. The daemon may be reading
    /// something else first, or be away; what it sends next says how it
    /// is.
    pub fn reading_more(&mut self, project: ProjectId, kind: WireOpenItemKind) {
        if let Some(items) = self.items.get_mut(&project) {
            match kind {
                WireOpenItemKind::PullRequest => items.more_pull_requests.loading = true,
                WireOpenItemKind::Issue => items.more_issues.loading = true,
            }
        }
    }

    /// The rows are another daemon's: so was what was read.
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Hide `kind`'s items, or show them again.
    pub fn toggle(&mut self, kind: WireOpenItemKind) {
        if !self.collapsed.remove(&kind) {
            self.collapsed.insert(kind);
        }
    }

    /// Whether there is a list for `project`: its repository is on GitHub.
    /// Not before the daemon said so, so a project elsewhere never shows
    /// an empty one.
    pub fn is_listed(&self, project: ProjectId) -> bool {
        self.items
            .get(&project)
            .is_some_and(|items| items.repository.is_some())
    }

    /// `project`'s rows; none when it has no list ([`Self::is_listed`]).
    pub fn rows(&self, project: ProjectId) -> Vec<OpenItemRow> {
        let Some(items) = self
            .items
            .get(&project)
            .filter(|items| items.repository.is_some())
        else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        rows.extend(items.problem.clone().map(OpenItemRow::Problem));
        let read = items.read_at_ms.is_some();
        let pulls = items.pull_requests.iter().map(|pull| OpenItemRow::Item {
            kind: WireOpenItemKind::PullRequest,
            number: pull.number,
            title: pull.title.clone(),
            number_label: format!("#{}", pull.number),
            tone: pull_tone(pull),
            url: pull.url.clone(),
        });
        let issues = items.issues.iter().map(|issue| OpenItemRow::Item {
            kind: WireOpenItemKind::Issue,
            number: issue.number,
            title: issue.title.clone(),
            number_label: format!("#{}", issue.number),
            tone: None,
            url: issue.url.clone(),
        });
        self.push_section(
            &mut rows,
            WireOpenItemKind::PullRequest,
            read.then_some(items.more_pull_requests),
            pulls,
        );
        self.push_section(
            &mut rows,
            WireOpenItemKind::Issue,
            read.then_some(items.more_issues),
            issues,
        );
        rows
    }

    /// `kind`'s title, then its items unless they are hidden.
    fn push_section(
        &self,
        rows: &mut Vec<OpenItemRow>,
        kind: WireOpenItemKind,
        more: Option<WireMoreItems>,
        items: impl Iterator<Item = OpenItemRow>,
    ) {
        let collapsed = self.collapsed.contains(&kind);
        rows.push(OpenItemRow::Section {
            kind,
            count: more.map(|more| more.total),
            collapsed,
        });
        if collapsed {
            return;
        }
        rows.extend(items);
        if let Some(more) = more.filter(|more| more.more) {
            rows.push(OpenItemRow::More {
                kind,
                loading: more.loading,
            });
        }
    }
}

/// An open pull request's tone: what needs someone first (failing checks,
/// changes asked for), a draft grey, else open's green.
fn pull_tone(pull: &WirePullRequestSummary) -> Option<Tone> {
    if pull.checks == Some(WireChecks::Failing) {
        Some(Tone::Error)
    } else if pull.review == Some(WireReviewDecision::ChangesRequested) {
        Some(Tone::Warning)
    } else if pull.state == WirePullRequestState::Draft {
        None
    } else {
        Some(Tone::Success)
    }
}

/// Open items as the canvas's sidebar has them, for the gallery and tests:
/// two pull requests (one failing) and two issues listed, of more issues.
pub fn fixture() -> WireOpenItems {
    use oneiric_protocol::open_items::WireOpenIssue;
    use oneiric_protocol::pull_requests::WireGithubRepository;

    let pull = |number: u64, title: &str, checks| WirePullRequestSummary {
        number,
        title: title.into(),
        url: format!("https://github.com/acme/web/pull/{number}"),
        state: WirePullRequestState::Open,
        author: Some("octocat".into()),
        created_at_ms: None,
        review: None,
        checks: Some(checks),
        failing_checks: 0,
        comments: 0,
        base_branch: "main".into(),
        head_branch: format!("branch-{number}"),
    };
    let issue = |number: u64, title: &str| WireOpenIssue {
        number,
        title: title.into(),
        url: format!("https://github.com/acme/web/issues/{number}"),
    };
    WireOpenItems {
        repository: Some(WireGithubRepository {
            owner: "acme".into(),
            name: "web".into(),
        }),
        pull_requests: vec![
            pull(131, "Rate-limit /api/export", WireChecks::Passing),
            pull(128, "Fix CSV encoding", WireChecks::Failing),
        ],
        more_pull_requests: WireMoreItems {
            total: 2,
            more: false,
            loading: false,
        },
        issues: vec![
            issue(418, "CSV export breaks on emoji"),
            issue(412, "Rate-limit /api/export"),
        ],
        more_issues: WireMoreItems {
            total: 14,
            more: true,
            loading: false,
        },
        read_at_ms: Some(1),
        problem: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: ProjectId = ProjectId::new(1);

    fn model(items: WireOpenItems) -> OpenItemsModel {
        let mut model = OpenItemsModel::default();
        model.set(PROJECT, items);
        model
    }

    /// Each row in a word or two.
    fn words(model: &OpenItemsModel) -> Vec<String> {
        model
            .rows(PROJECT)
            .into_iter()
            .map(|row| match row {
                OpenItemRow::Section {
                    kind,
                    count,
                    collapsed,
                } => format!(
                    "{} {}{}",
                    section_title(kind),
                    count.map_or("?".into(), |count| count.to_string()),
                    if collapsed { " hidden" } else { "" }
                ),
                OpenItemRow::Item { number_label, .. } => {
                    number_label.strip_prefix('#').unwrap().to_owned()
                }
                OpenItemRow::More { loading, .. } => if loading {
                    LOADING_MORE_LABEL
                } else {
                    SHOW_MORE_LABEL
                }
                .into(),
                OpenItemRow::Problem(text) => text,
            })
            .collect()
    }

    #[test]
    fn each_kind_is_listed_under_how_many_are_open_in_all() {
        assert_eq!(
            words(&model(fixture())),
            [
                "Pull requests 2",
                "131",
                "128",
                "Issues 14",
                "418",
                "412",
                "Show more"
            ]
        );
    }

    #[test]
    fn a_folded_kind_shows_its_title_alone() {
        let mut model = model(fixture());
        model.toggle(WireOpenItemKind::Issue);
        assert_eq!(words(&model).last().unwrap(), "Issues 14 hidden");
        model.toggle(WireOpenItemKind::Issue);
        assert_eq!(words(&model).last().unwrap(), "Show more");
    }

    #[test]
    fn the_next_page_says_so_while_it_is_read() {
        let mut items = fixture();
        items.more_issues.loading = true;
        assert_eq!(words(&model(items)).last().unwrap(), "Loading…");
    }

    #[test]
    fn a_project_not_on_github_or_not_read_yet_has_no_list() {
        assert!(!OpenItemsModel::default().is_listed(PROJECT));
        let elsewhere = model(WireOpenItems {
            read_at_ms: Some(1),
            ..WireOpenItems::default()
        });
        assert!(!elsewhere.is_listed(PROJECT));
        assert_eq!(elsewhere.rows(PROJECT), []);
        assert!(model(fixture()).is_listed(PROJECT));
    }

    #[test]
    fn a_read_that_failed_says_why_over_what_was_read() {
        let mut items = fixture();
        items.problem = Some("error connecting to api.github.com".into());
        assert_eq!(
            words(&model(items))[0],
            "error connecting to api.github.com"
        );
        // The first one failed: how many there are is not known.
        let first = model(WireOpenItems {
            repository: fixture().repository,
            problem: Some("no".into()),
            ..WireOpenItems::default()
        });
        assert_eq!(words(&first), ["no", "Pull requests ?", "Issues ?"]);
    }

    #[test]
    fn a_pull_requests_tone_is_what_needs_someone_first() {
        let mut pull = fixture().pull_requests.remove(0);
        assert_eq!(pull_tone(&pull), Some(Tone::Success));
        pull.state = WirePullRequestState::Draft;
        assert_eq!(pull_tone(&pull), None);
        pull.review = Some(WireReviewDecision::ChangesRequested);
        assert_eq!(pull_tone(&pull), Some(Tone::Warning));
        pull.checks = Some(WireChecks::Failing);
        assert_eq!(pull_tone(&pull), Some(Tone::Error));
    }

    #[test]
    fn a_project_is_asked_for_once() {
        let mut model = OpenItemsModel::default();
        assert_eq!(model.follow(None), None);
        assert_eq!(model.follow(Some(PROJECT)), Some(Some(PROJECT)));
        assert_eq!(model.follow(Some(PROJECT)), None);
        assert_eq!(model.follow(None), Some(None));
    }
}
