//! The Pull requests panel (ADR 0022; the design canvas's Git & GitHub
//! boards 5 and 6): the selected thread's pull requests, those opened from
//! the branches it works on, under "Open", "Closed" and "Merged"; and one
//! pull request opened from its row, as GitHub's own page shows it: its
//! state, branches and stack over its conversation (people and labels,
//! description, what a merge waits for, activity), its commits and the
//! files it changes, with a comment box and the merge button at the foot.
//!
//! The daemon reads all of it through the user's `gh` while the panel
//! follows it ([`PullRequestPanel::follow`]), works out the stack and
//! whether it can be merged, and does what the user asks of it
//! ([`PullRequestRequest`]); this model keeps what it sent and words it.
//! What is open, the merge method picked and a comment being written are
//! this window's own state.
//!
//! Later slices' actions are left out until they do something: the
//! header's "New", editing the description, people and labels, replying to
//! and resolving review threads, and sending any of it to Claude.

use std::collections::BTreeMap;

use oneiric_protocol::ThreadId;
use oneiric_protocol::github::{WireChecks, WirePullRequestState, WireReviewDecision};
use oneiric_protocol::pull_requests::{
    WireActivity, WireCheck, WireCheckState, WireGithubRepository, WireMergeBlock, WireMergeMethod,
    WireMergeWhenReady, WirePullRequestAction, WirePullRequestList, WirePullRequestOverview,
    WirePullRequestSummary, WirePullRequestView, WireReviewThread, WireVerdict,
};

use super::changes::{FileRow, listed_file};
use super::{CommandOutcome, Tone, age};

/// The panel's title, and the status bar button's name.
pub const PULL_REQUESTS_LABEL: &str = "Pull requests";
/// Beside the title: whose they are.
pub const THIS_THREAD_LABEL: &str = "this thread";
/// The open pull request's back button.
pub const BACK_LABEL: &str = "Back to pull requests";
/// The header's refresh button.
pub const REFRESH_LABEL: &str = "Refresh";
/// The open pull request's number, which links out.
pub const OPEN_ON_GITHUB_LABEL: &str = "Open on GitHub";
/// On the row whose branch is checked out where the thread works.
pub const CHECKED_OUT_LABEL: &str = "checked out";
/// What the panel says with no thread selected.
pub const NO_THREAD_LABEL: &str = "Select a thread to see its pull requests";
/// What it says while the first read runs.
pub const LOADING_LABEL: &str = "Reading pull requests…";
/// What it says when the thread's branch is not on GitHub.
pub const NOT_ON_GITHUB_LABEL: &str = "This thread's branch is not on GitHub";
/// What it says when no branch of the thread's has had a pull request.
pub const NO_PULL_REQUESTS_LABEL: &str = "No pull requests from this thread yet";
/// What the description says when there is none.
pub const NO_DESCRIPTION_LABEL: &str = "No description provided.";
/// The comment box.
pub const COMMENT_PLACEHOLDER: &str = "Leave a comment";
pub const COMMENT_LABEL: &str = "Comment";
pub const CLOSE_LABEL: &str = "Close pull request";
pub const CLOSE_WITH_COMMENT_LABEL: &str = "Close with comment";
/// The switch beside the merge button.
pub const MERGE_WHEN_READY_LABEL: &str = "Merge when ready";
/// Over the merge methods, in the merge button's menu.
pub const METHOD_LABEL: &str = "Method";

/// One row of the list, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListRow {
    /// A state's title and how many are in it: "Open 2".
    Section {
        title: &'static str,
        count: usize,
    },
    Pull(PullRow),
    /// Why the list may be out of date: the last read failed.
    Problem(String),
}

/// What a pull request's row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRow {
    pub number: u64,
    pub title: String,
    /// "#31".
    pub number_label: String,
    /// Its branch is checked out where the thread works: shown selected.
    pub checked_out: bool,
    /// Its state's icon tone; `None` for a draft, which is grey.
    pub tone: Option<Tone>,
    /// The line under the title, its parts in their tones.
    pub meta: Vec<MetaPart>,
}

/// A part of a meta line: what it says, its icon, and their tones (the
/// line's own colour without one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaPart {
    pub text: String,
    pub icon: Option<(MetaIcon, Option<Tone>)>,
    pub tone: Option<Tone>,
}

impl MetaPart {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            icon: None,
            tone: None,
        }
    }

    fn marked(text: impl Into<String>, icon: MetaIcon, tone: Option<Tone>) -> Self {
        Self {
            text: text.into(),
            icon: Some((icon, tone)),
            tone: None,
        }
    }

    fn toned(mut self, tone: Tone) -> Self {
        self.tone = Some(tone);
        self
    }
}

/// The small icons a line uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaIcon {
    Check,
    Cross,
    Pending,
    Comment,
    /// A pull request in a stack.
    Stack,
}

/// What the list's body is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListBody {
    /// One line, as Zed's empty panels say it.
    Empty(String),
    Rows(Vec<ListRow>),
}

/// What the open pull request shows under its header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PullRequestTab {
    #[default]
    Conversation,
    Commits,
    Changes,
}

impl PullRequestTab {
    pub const ALL: [Self; 3] = [Self::Conversation, Self::Commits, Self::Changes];

    pub fn label(self) -> &'static str {
        match self {
            Self::Conversation => "Conversation",
            Self::Commits => "Commits",
            Self::Changes => "Changes",
        }
    }
}

/// The block over the open pull request's tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewHeader {
    /// "#31".
    pub number_label: String,
    /// "Open", "Draft", "Merged", "Closed", in its tone (none for a draft).
    pub state: (&'static str, Option<Tone>),
    /// "you opened 2h ago".
    pub opened: String,
    /// The author's initial, for the avatar.
    pub initial: String,
    pub additions: String,
    pub deletions: String,
    pub head_branch: String,
    pub base_branch: String,
    /// main ← #29 ← #31 ← #34, when it sits in a stack; else empty.
    pub stack: Vec<StackStep>,
    /// Each tab, how many it holds, and whether it is the one shown.
    pub tabs: Vec<(PullRequestTab, Option<u64>, bool)>,
    /// Its page on GitHub.
    pub url: String,
}

/// A step of a stack, from the branch it merges into up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackStep {
    /// "main", "#29".
    pub label: String,
    /// A pull request's number and title; `None` for the branch at the
    /// bottom.
    pub pull: Option<(u64, String)>,
    /// It is the one open.
    pub current: bool,
}

/// One block of the open pull request, top to bottom, for a list whose
/// items may differ in height.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverviewItem {
    Header(OverviewHeader),
    /// A section's title, with a line over it unless the header's own is
    /// there.
    Section {
        title: &'static str,
        line: bool,
    },
    /// A label and its values: "Reviewers  ana-r ✓  mo-k pending".
    Detail {
        label: &'static str,
        values: Vec<Chip>,
    },
    /// Markdown, rendered as the conversation renders it.
    Markdown {
        key: String,
        text: String,
    },
    /// A muted line.
    Note(String),
    /// Something a merge waits for, or no longer does.
    Merge(MergeRow),
    /// A check, listed under the checks' line while it is unfolded.
    Check(CheckRow),
    Activity(ActivityRow),
    Commit(CommitRow),
    /// A file it changes, by its place in the list.
    File(usize, FileRow),
    /// The space a section ends with.
    Gap,
    /// Why it may be out of date, or missing.
    Problem(String),
}

/// A value in a detail row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    pub text: String,
    pub kind: ChipKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChipKind {
    /// A person, with their initial and where they stand.
    Person {
        initial: String,
        verdict: Option<Standing>,
    },
    /// A label, its dot in the theme's tone nearest its GitHub colour (as
    /// board 6 draws labels); `None` for a grey one.
    Label(Option<Tone>),
    Text,
    /// A muted aside: "closes on merge", "None".
    Aside,
}

/// Where a reviewer stands: a check once they approved, else a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Approved,
    Word(&'static str, Option<Tone>),
}

/// A line of the Merge section: "✗ 4 checks  lint failed  1 failing".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRow {
    /// Its icon, or `None` for a dot, in `tone`.
    pub icon: Option<MetaIcon>,
    pub tone: Tone,
    pub title: String,
    pub detail: String,
    pub state: String,
    /// The state's own tone; the line's quiet colour without one.
    pub state_tone: Option<Tone>,
    pub click: Option<MergeRowClick>,
}

/// What a click on a line of the Merge section does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeRowClick {
    /// Lists each check under it, or hides them again.
    ToggleChecks,
    /// Opens the pull request it names.
    Open(u64),
}

/// A check's row: its state's tone, name, group, state and link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRow {
    pub name: String,
    pub group: Option<String>,
    pub icon: MetaIcon,
    pub tone: Tone,
    pub state: &'static str,
    pub url: Option<String>,
}

/// An item of the activity: who did what when, and what it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityRow {
    pub key: String,
    pub mark: ActivityMark,
    /// The actor ("you", a login).
    pub actor: String,
    /// What they did: "pushed 2 commits", "approved with 2 comments".
    pub action: String,
    pub age: Option<String>,
    /// Commits pushed: each short id and headline.
    pub commits: Vec<(String, String)>,
    /// A comment or a review's text, in Markdown.
    pub body: Option<String>,
    /// A review's threads not resolved.
    pub threads: Vec<ThreadCard>,
    /// "2 threads resolved", once some are.
    pub resolved: Option<String>,
}

/// What an activity item starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityMark {
    /// Someone's initial, for their avatar.
    Person(String),
    /// Commits.
    Commits,
    /// The pull request changed state.
    State(Option<Tone>),
}

/// A review thread, over the first comment in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadCard {
    /// "export.ts:21".
    pub place: String,
    /// "2 replies · unresolved".
    pub note: String,
    pub author: String,
    pub text: String,
}

/// A commit's row in the Commits tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitRow {
    pub headline: String,
    pub initial: String,
    pub author: String,
    pub age: Option<String>,
    pub short_oid: String,
}

/// The bar with the merge button, at the panel's foot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeBar {
    /// "Merge when ready" is on.
    pub when_ready: bool,
    /// Why it cannot be switched, for its tooltip; `None` when it can.
    pub when_ready_locked: Option<&'static str>,
    /// "Squash and merge", or "Merging…" while it runs.
    pub label: &'static str,
    /// Why it cannot be merged now, for its tooltip; `None` when it can.
    pub blocked: Option<String>,
    /// The methods to pick from, with the one picked.
    pub methods: Vec<(WireMergeMethod, &'static str, bool)>,
    /// "Merge into eng-410 anyway": another should merge first, but GitHub
    /// would merge this one now.
    pub anyway: Option<String>,
}

/// The comment box's buttons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentBar {
    /// "Comment", or "Commenting…" while it runs.
    pub label: &'static str,
    /// Nothing is being done to the pull request, so something can be.
    pub free: bool,
    /// It is open, so it can be closed.
    pub can_close: bool,
}

/// What to ask of the daemon: `action` on pull request `number` of
/// `repository`, `thread_id`'s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestRequest {
    pub thread_id: ThreadId,
    pub repository: WireGithubRepository,
    pub number: u64,
    pub action: WirePullRequestAction,
}

/// A thread's pull request, by its number.
pub type PullRequestKey = (ThreadId, u64);

/// What this window is doing to pull requests, and comments being
/// written; kept while others are shown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Acts {
    running: BTreeMap<PullRequestKey, Running>,
    /// Why the last action failed.
    problems: BTreeMap<PullRequestKey, String>,
    /// Comments being written on pull requests the box is not on.
    drafts: BTreeMap<PullRequestKey, String>,
    /// The pull request whose comment the box holds.
    boxed: Option<PullRequestKey>,
    /// The comment GitHub took while the box held it, until the box is
    /// next looked at.
    sent: Option<String>,
}

/// An action on its way.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Running {
    action: WirePullRequestAction,
    /// GitHub has done it: only the read that shows so is awaited.
    done: bool,
}

/// The panel: the thread shown, what the daemon sent of it, and what is
/// open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRequestPanel {
    thread_id: Option<ThreadId>,
    list: Option<WirePullRequestList>,
    open: Option<u64>,
    view: Option<(u64, WirePullRequestView)>,
    tab: PullRequestTab,
    /// Each check is listed under the checks' line.
    checks_open: bool,
    /// The merge method picked in this window.
    method: Option<WireMergeMethod>,
    /// The signed-in GitHub login, to say "you".
    login: Option<String>,
    acts: Acts,
}

impl PullRequestPanel {
    /// Show `thread_id`'s pull requests (or none): what was shown goes,
    /// the open one too. The same thread again keeps them.
    pub fn show(&mut self, thread_id: Option<ThreadId>) {
        if self.thread_id != thread_id {
            *self = Self {
                thread_id,
                login: self.login.take(),
                acts: std::mem::take(&mut self.acts),
                ..Self::default()
            };
        }
    }

    pub fn thread_id(&self) -> Option<ThreadId> {
        self.thread_id
    }

    /// The signed-in login, from the daemon's GitHub report.
    pub fn set_login(&mut self, login: Option<String>) {
        self.login = login;
    }

    /// What the daemon should follow for this panel: the thread shown and
    /// the pull request open.
    pub fn follow(&self) -> (Option<ThreadId>, Option<u64>) {
        (self.thread_id, self.thread_id.and(self.open))
    }

    /// The thread's pull requests came.
    pub fn set_list(&mut self, thread_id: ThreadId, list: WirePullRequestList) {
        if self.thread_id == Some(thread_id) {
            self.list = Some(list);
        }
    }

    /// A pull request of the thread came.
    pub fn set_view(&mut self, thread_id: ThreadId, number: u64, view: WirePullRequestView) {
        let key = (thread_id, number);
        // It shows what was done to it.
        if self.acts.running.get(&key).is_some_and(|act| act.done) {
            self.acts.running.remove(&key);
        }
        if self.thread_id == Some(thread_id) && self.open == Some(number) {
            self.view = Some((number, view));
        }
    }

    /// Open pull request `number`.
    pub fn open(&mut self, number: u64) {
        if self.open != Some(number) {
            self.back();
            self.open = Some(number);
        }
    }

    /// Back to the list.
    pub fn back(&mut self) {
        self.open = None;
        self.view = None;
        self.tab = PullRequestTab::default();
        self.checks_open = false;
        self.method = None;
    }

    pub fn opened(&self) -> Option<u64> {
        self.open
    }

    /// The pull request open, and whose thread it is.
    pub fn open_key(&self) -> Option<PullRequestKey> {
        Some((self.thread_id?, self.open?))
    }

    pub fn tab(&self) -> PullRequestTab {
        self.tab
    }

    pub fn select_tab(&mut self, tab: PullRequestTab) {
        self.tab = tab;
    }

    /// List each check under the checks' line, or hide them again.
    pub fn toggle_checks(&mut self) {
        self.checks_open = !self.checks_open;
    }

    /// The list's body as of `now`.
    pub fn body(&self, now: u64) -> ListBody {
        if self.thread_id.is_none() {
            return ListBody::Empty(NO_THREAD_LABEL.to_owned());
        }
        let Some(list) = &self.list else {
            return ListBody::Empty(LOADING_LABEL.to_owned());
        };
        if list.repository.is_none() {
            // Not on GitHub, unless git could not say.
            return ListBody::Empty(
                list.problem
                    .clone()
                    .unwrap_or_else(|| NOT_ON_GITHUB_LABEL.to_owned()),
            );
        }
        if list.pull_requests.is_empty() {
            return ListBody::Empty(match &list.problem {
                Some(problem) if list.read_at_ms.is_none() => problem.clone(),
                _ => NO_PULL_REQUESTS_LABEL.to_owned(),
            });
        }
        let mut rows = Vec::new();
        if let Some(problem) = &list.problem {
            rows.push(ListRow::Problem(problem.clone()));
        }
        let groups: [(&str, &[WirePullRequestState]); 3] = [
            (
                "Open",
                &[WirePullRequestState::Open, WirePullRequestState::Draft],
            ),
            ("Closed", &[WirePullRequestState::Closed]),
            ("Merged", &[WirePullRequestState::Merged]),
        ];
        for (title, states) in groups {
            let pulls: Vec<ListRow> = list
                .pull_requests
                .iter()
                .filter(|listed| states.contains(&listed.pull_request.state))
                .map(|listed| {
                    ListRow::Pull(self.row(&listed.pull_request, listed.checked_out, now))
                })
                .collect();
            if !pulls.is_empty() {
                rows.push(ListRow::Section {
                    title,
                    count: pulls.len(),
                });
                rows.extend(pulls);
            }
        }
        ListBody::Rows(rows)
    }

    fn row(&self, pull: &WirePullRequestSummary, checked_out: bool, now: u64) -> PullRow {
        // "you · 2h", "ana-r · 3d".
        let who = self.who(pull.author.as_deref());
        let mut meta = vec![MetaPart::plain(match pull.created_at_ms {
            Some(at) => format!("{who} · {}", age(at, now)),
            None => who,
        })];
        meta.extend(status_parts(pull));
        PullRow {
            number: pull.number,
            title: pull.title.clone(),
            number_label: format!("#{}", pull.number),
            checked_out,
            tone: state_tone(pull.state),
            meta,
        }
    }

    fn who(&self, login: Option<&str>) -> String {
        match login {
            Some(login) if Some(login) == self.login.as_deref() => "you".to_owned(),
            Some(login) => login.to_owned(),
            None => "ghost".to_owned(),
        }
    }

    /// The open pull request, once read.
    fn read(&self) -> Option<&WirePullRequestOverview> {
        self.view.as_ref()?.1.pull_request.as_ref()
    }

    /// The open pull request's bar title: its title, from the list until
    /// it is read.
    pub fn open_title(&self) -> Option<String> {
        let number = self.open?;
        let listed = || {
            self.list
                .as_ref()?
                .pull_requests
                .iter()
                .find(|listed| listed.pull_request.number == number)
                .map(|listed| listed.pull_request.title.clone())
        };
        Some(
            self.read()
                .map(|pull| pull.title.clone())
                .or_else(listed)
                .unwrap_or_else(|| format!("#{number}")),
        )
    }

    /// The open pull request's blocks as of `now`; empty while it is read.
    pub fn overview(&self, now: u64) -> Vec<OverviewItem> {
        let Some((_, view)) = &self.view else {
            return Vec::new();
        };
        let mut items = Vec::new();
        if let Some(problem) = &view.problem {
            items.push(OverviewItem::Problem(problem.clone()));
        }
        let Some(pull) = &view.pull_request else {
            return items;
        };
        items.push(OverviewItem::Header(self.header(pull, now)));
        match self.tab {
            PullRequestTab::Conversation => self.conversation(pull, now, &mut items),
            PullRequestTab::Commits => {
                items.push(OverviewItem::Gap);
                let left_out = pull.commits.saturating_sub(pull.commit_log.len() as u64);
                if left_out > 0 {
                    items.push(OverviewItem::Note(format!("{left_out} earlier on GitHub.")));
                }
                items.extend(pull.commit_log.iter().map(|commit| {
                    OverviewItem::Commit(CommitRow {
                        headline: commit.headline.clone(),
                        initial: initial(commit.author.as_deref()),
                        author: self.who(commit.author.as_deref()),
                        age: commit.at_ms.map(|at| age(at, now)),
                        short_oid: commit.short_oid.clone(),
                    })
                }));
            }
            PullRequestTab::Changes => {
                items.push(OverviewItem::Gap);
                items.extend(
                    pull.files
                        .iter()
                        .map(listed_file)
                        .enumerate()
                        .map(|(index, file)| OverviewItem::File(index, file)),
                );
                let left_out = pull.changed_files.saturating_sub(pull.files.len() as u64);
                if left_out > 0 {
                    items.push(OverviewItem::Note(format!("{left_out} more on GitHub.")));
                }
            }
        }
        items
    }

    fn header(&self, pull: &WirePullRequestOverview, now: u64) -> OverviewHeader {
        let who = self.who(pull.author.as_deref());
        let opened = match pull.created_at_ms {
            Some(at) => match age(at, now).as_str() {
                "now" => format!("{who} opened just now"),
                age => format!("{who} opened {age} ago"),
            },
            None => format!("{who} opened it"),
        };
        let stack = pull.stack.as_ref().map_or_else(Vec::new, |stack| {
            let base = StackStep {
                label: stack.base.clone(),
                pull: None,
                current: false,
            };
            std::iter::once(base)
                .chain(stack.pull_requests.iter().map(|step| StackStep {
                    label: format!("#{}", step.number),
                    pull: Some((step.number, step.title.clone())),
                    current: step.number == pull.number,
                }))
                .collect()
        });
        OverviewHeader {
            number_label: format!("#{}", pull.number),
            state: state_word(pull.state),
            opened,
            initial: initial(pull.author.as_deref()),
            additions: format!("+{}", pull.additions),
            deletions: format!("−{}", pull.deletions),
            head_branch: pull.head_branch.clone(),
            base_branch: pull.base_branch.clone(),
            stack,
            tabs: PullRequestTab::ALL
                .into_iter()
                .map(|tab| {
                    let count = match tab {
                        PullRequestTab::Conversation => pull.comments,
                        PullRequestTab::Commits => pull.commits,
                        PullRequestTab::Changes => pull.changed_files,
                    };
                    (tab, (count > 0).then_some(count), tab == self.tab)
                })
                .collect(),
            url: pull.url.clone(),
        }
    }

    fn conversation(
        &self,
        pull: &WirePullRequestOverview,
        now: u64,
        items: &mut Vec<OverviewItem>,
    ) {
        items.push(OverviewItem::Section {
            title: "Details",
            line: false,
        });
        items.extend(self.details(pull));
        items.push(OverviewItem::Section {
            title: "Description",
            line: true,
        });
        items.push(if pull.body.trim().is_empty() {
            OverviewItem::Note(NO_DESCRIPTION_LABEL.to_owned())
        } else {
            OverviewItem::Markdown {
                key: format!("pr-{}-body", pull.number),
                text: pull.body.clone(),
            }
        });
        let merge = self.merge_rows(pull);
        if !merge.is_empty() {
            items.push(OverviewItem::Section {
                // Merged or closed, only its checks are left to say.
                title: if pull.merging.is_some() {
                    "Merge"
                } else {
                    "Checks"
                },
                line: true,
            });
            for row in merge {
                let checks = row.click == Some(MergeRowClick::ToggleChecks) && self.checks_open;
                items.push(OverviewItem::Merge(row));
                if checks {
                    items.extend(
                        pull.check_runs
                            .iter()
                            .map(|check| OverviewItem::Check(check_row(check))),
                    );
                }
            }
            items.push(OverviewItem::Gap);
        }
        items.push(OverviewItem::Section {
            title: "Activity",
            line: true,
        });
        if pull.earlier_activity {
            items.push(OverviewItem::Note(
                "Older activity is on GitHub.".to_owned(),
            ));
        }
        items.extend(
            self.activity(pull, now)
                .into_iter()
                .map(OverviewItem::Activity),
        );
        items.push(OverviewItem::Gap);
    }

    fn details(&self, pull: &WirePullRequestOverview) -> Vec<OverviewItem> {
        let person = |name: &str, verdict: Option<Standing>| Chip {
            text: self.who(Some(name)),
            kind: ChipKind::Person {
                initial: initial(Some(name)),
                verdict,
            },
        };
        let none = || {
            vec![Chip {
                text: "None".to_owned(),
                kind: ChipKind::Aside,
            }]
        };
        let reviewers: Vec<Chip> = pull
            .reviewers
            .iter()
            .map(|reviewer| person(&reviewer.name, Some(standing(reviewer.verdict))))
            .collect();
        let assignees: Vec<Chip> = pull
            .assignees
            .iter()
            .map(|assignee| person(assignee, None))
            .collect();
        let labels: Vec<Chip> = pull
            .labels
            .iter()
            .map(|label| Chip {
                text: label.name.clone(),
                kind: ChipKind::Label(label_tone(&label.color)),
            })
            .collect();
        let mut items = vec![
            OverviewItem::Detail {
                label: "Reviewers",
                values: if reviewers.is_empty() {
                    none()
                } else {
                    reviewers
                },
            },
            OverviewItem::Detail {
                label: "Assignees",
                values: if assignees.is_empty() {
                    none()
                } else {
                    assignees
                },
            },
            OverviewItem::Detail {
                label: "Labels",
                values: if labels.is_empty() { none() } else { labels },
            },
        ];
        if let Some(milestone) = &pull.milestone {
            items.push(OverviewItem::Detail {
                label: "Milestone",
                values: vec![Chip {
                    text: milestone.clone(),
                    kind: ChipKind::Text,
                }],
            });
        }
        if !pull.closing_issues.is_empty() {
            let mut values: Vec<Chip> = pull
                .closing_issues
                .iter()
                .map(|issue| Chip {
                    text: format!("#{} {}", issue.number, issue.title),
                    kind: ChipKind::Text,
                })
                .collect();
            if pull.merging.is_some() {
                values.push(Chip {
                    text: "closes on merge".to_owned(),
                    kind: ChipKind::Aside,
                });
            }
            items.push(OverviewItem::Detail {
                label: if pull.closing_issues.len() == 1 {
                    "Issue"
                } else {
                    "Issues"
                },
                values,
            });
        }
        items
    }

    /// How the checks, the threads, the reviews, the stack and a clean
    /// merge stand; only the checks once it is merged or closed.
    fn merge_rows(&self, pull: &WirePullRequestOverview) -> Vec<MergeRow> {
        let mut rows: Vec<MergeRow> = checks_line(pull).into_iter().collect();
        let Some(merging) = &pull.merging else {
            return rows;
        };
        let line = |icon, tone, title: &str, detail: String, state: &str| MergeRow {
            icon,
            tone,
            title: title.to_owned(),
            detail,
            state: state.to_owned(),
            state_tone: Some(tone),
            click: None,
        };
        if pull.unresolved_threads > 0 {
            let from: Vec<String> = pull
                .unresolved_from
                .iter()
                .map(|login| self.who(Some(login)))
                .collect();
            rows.push(line(
                None,
                Tone::Warning,
                &counted(u64::from(pull.unresolved_threads), "thread"),
                if from.is_empty() {
                    String::new()
                } else {
                    format!("from {}", from.join(", "))
                },
                "unresolved",
            ));
        }
        match pull.review {
            Some(WireReviewDecision::ChangesRequested) => rows.push(line(
                None,
                Tone::Warning,
                "Review",
                "changes requested".to_owned(),
                "blocked",
            )),
            Some(WireReviewDecision::ReviewRequired) => rows.push(line(
                None,
                Tone::Warning,
                "Review",
                "required".to_owned(),
                "waiting",
            )),
            // The reviewers' line says who approved it.
            Some(WireReviewDecision::Approved) | None => {}
        }
        match merging.blocked {
            Some(WireMergeBlock::StackedOn { number, .. }) => rows.push(MergeRow {
                state_tone: None,
                click: Some(MergeRowClick::Open(number)),
                ..line(
                    Some(MetaIcon::Stack),
                    Tone::Warning,
                    &format!("#{number}"),
                    "merges first".to_owned(),
                    "waiting",
                )
            }),
            Some(WireMergeBlock::Behind) => rows.push(line(
                None,
                Tone::Warning,
                "Out of date",
                format!("with {}", pull.base_branch),
                "behind",
            )),
            _ => {}
        }
        match pull.mergeable {
            Some(true) => rows.push(line(
                Some(MetaIcon::Check),
                Tone::Success,
                "No conflicts",
                format!("with {}", pull.base_branch),
                "clean",
            )),
            Some(false) => rows.push(line(
                Some(MetaIcon::Cross),
                Tone::Error,
                "Conflicts",
                format!("with {}", pull.base_branch),
                "blocked",
            )),
            None => {}
        }
        rows
    }

    /// The timeline as rows, a run of commits by one author as one.
    fn activity(&self, pull: &WirePullRequestOverview, now: u64) -> Vec<ActivityRow> {
        let mut rows: Vec<ActivityRow> = Vec::new();
        for (index, item) in pull.activity.iter().enumerate() {
            let ago = |at: &Option<u64>| at.map(|at| age(at, now));
            let row =
                |mark: ActivityMark, actor: &Option<String>, action: String, at| ActivityRow {
                    key: format!("pr-{}-activity-{index}", pull.number),
                    mark,
                    actor: self.who(actor.as_deref()),
                    action,
                    age: ago(at),
                    commits: Vec::new(),
                    body: None,
                    threads: Vec::new(),
                    resolved: None,
                };
            let person = |login: &Option<String>| ActivityMark::Person(initial(login.as_deref()));
            let said = |body: &String| (!body.trim().is_empty()).then(|| body.clone());
            let row = match item {
                WireActivity::Commit(commit) => {
                    let made = (commit.short_oid.clone(), commit.headline.clone());
                    if let Some(last) = rows.last_mut()
                        && last.mark == ActivityMark::Commits
                        && last.actor == self.who(commit.author.as_deref())
                    {
                        last.commits.push(made);
                        last.action = pushed(last.commits.len());
                        last.age = ago(&commit.at_ms);
                        continue;
                    }
                    ActivityRow {
                        commits: vec![made],
                        ..row(
                            ActivityMark::Commits,
                            &commit.author,
                            pushed(1),
                            &commit.at_ms,
                        )
                    }
                }
                WireActivity::Comment {
                    author,
                    at_ms,
                    body,
                    ..
                } => ActivityRow {
                    body: said(body),
                    ..row(person(author), author, "commented".to_owned(), at_ms)
                },
                WireActivity::Review {
                    author,
                    at_ms,
                    verdict,
                    body,
                    comments,
                    threads,
                    ..
                } => {
                    let word = match verdict {
                        WireVerdict::Approved => "approved",
                        WireVerdict::ChangesRequested => "requested changes",
                        WireVerdict::Dismissed => "had a review dismissed",
                        WireVerdict::Commented | WireVerdict::Requested => "reviewed",
                    };
                    let action = match comments {
                        0 => word.to_owned(),
                        n => format!("{word} with {}", counted(u64::from(*n), "comment")),
                    };
                    let resolved = threads.iter().filter(|thread| thread.resolved).count();
                    ActivityRow {
                        body: said(body),
                        threads: threads
                            .iter()
                            .filter(|thread| !thread.resolved)
                            .map(|thread| self.thread_card(thread))
                            .collect(),
                        resolved: (resolved > 0)
                            .then(|| format!("{} resolved", counted(resolved as u64, "thread"))),
                        ..row(person(author), author, action, at_ms)
                    }
                }
                WireActivity::ReviewRequested {
                    actor,
                    at_ms,
                    reviewer,
                } => {
                    let action = match reviewer {
                        Some(reviewer) => {
                            format!("requested a review from {}", self.who(Some(reviewer)))
                        }
                        None => "requested a review".to_owned(),
                    };
                    row(person(actor), actor, action, at_ms)
                }
                WireActivity::ReadyForReview { actor, at_ms } => row(
                    ActivityMark::State(state_tone(WirePullRequestState::Open)),
                    actor,
                    "marked it ready for review".to_owned(),
                    at_ms,
                ),
                WireActivity::Merged { actor, at_ms, into } => row(
                    ActivityMark::State(state_tone(WirePullRequestState::Merged)),
                    actor,
                    format!("merged it into {into}"),
                    at_ms,
                ),
                WireActivity::Closed { actor, at_ms } => row(
                    ActivityMark::State(state_tone(WirePullRequestState::Closed)),
                    actor,
                    "closed it".to_owned(),
                    at_ms,
                ),
                WireActivity::Reopened { actor, at_ms } => row(
                    ActivityMark::State(state_tone(WirePullRequestState::Open)),
                    actor,
                    "reopened it".to_owned(),
                    at_ms,
                ),
            };
            rows.push(row);
        }
        rows
    }

    fn thread_card(&self, thread: &WireReviewThread) -> ThreadCard {
        let file = thread
            .path
            .rsplit_once('/')
            .map_or(thread.path.as_str(), |(_, name)| name);
        let replies = match thread.replies {
            0 => "no replies".to_owned(),
            1 => "1 reply".to_owned(),
            n => format!("{n} replies"),
        };
        ThreadCard {
            place: match thread.line {
                Some(line) => format!("{file}:{line}"),
                None => file.to_owned(),
            },
            note: format!("{replies} · unresolved"),
            author: self.who(thread.author.as_deref()),
            // One paragraph: the card clamps it.
            text: thread.body.split_whitespace().collect::<Vec<_>>().join(" "),
        }
    }

    // What the user does to the open pull request.

    /// The merge bar; `None` until it is read and once it is merged or
    /// closed.
    pub fn merge_bar(&self) -> Option<MergeBar> {
        let pull = self.read()?;
        let merging = pull.merging.as_ref()?;
        let running = self.running();
        let method = self.merge_method()?;
        let merges = matches!(running, Some(WirePullRequestAction::Merge { .. }));
        let when_ready = match running {
            Some(WirePullRequestAction::MergeWhenReady { .. }) => true,
            Some(WirePullRequestAction::CancelMergeWhenReady) => false,
            _ => merging.when_ready == WireMergeWhenReady::On,
        };
        Some(MergeBar {
            when_ready,
            when_ready_locked: match merging.when_ready {
                _ if running.is_some() => Some("Waiting for GitHub"),
                WireMergeWhenReady::On | WireMergeWhenReady::Off => None,
                WireMergeWhenReady::NotAllowed => {
                    Some("Auto-merge is off in this repository's settings on GitHub")
                }
                WireMergeWhenReady::Unavailable => Some("GitHub cannot merge it by itself now"),
            },
            label: if merges {
                "Merging…"
            } else {
                match method {
                    WireMergeMethod::Squash => "Squash and merge",
                    WireMergeMethod::Merge => "Merge",
                    WireMergeMethod::Rebase => "Rebase and merge",
                }
            },
            blocked: match merging.blocked {
                _ if running.is_some() => Some("Waiting for GitHub".to_owned()),
                None => None,
                Some(block) => Some(match block {
                    WireMergeBlock::NotPermitted => {
                        "You cannot merge into this repository".to_owned()
                    }
                    WireMergeBlock::Draft => "A draft cannot be merged".to_owned(),
                    WireMergeBlock::StackedOn { number, .. } => format!("#{number} merges first"),
                    WireMergeBlock::Conflicts => "It has conflicts with its base".to_owned(),
                    WireMergeBlock::Behind => "Its branch is behind its base".to_owned(),
                    WireMergeBlock::Requirements => {
                        "The repository's requirements are not met".to_owned()
                    }
                    WireMergeBlock::Checking => {
                        "GitHub is checking whether it can be merged".to_owned()
                    }
                }),
            },
            methods: merging
                .methods
                .iter()
                .map(|choice| {
                    let label = match choice {
                        WireMergeMethod::Squash => "Squash",
                        WireMergeMethod::Merge => "Merge commit",
                        WireMergeMethod::Rebase => "Rebase",
                    };
                    (*choice, label, *choice == method)
                })
                .collect(),
            anyway: (running.is_none()
                && matches!(
                    merging.blocked,
                    Some(WireMergeBlock::StackedOn {
                        mergeable: true,
                        ..
                    })
                ))
            .then(|| format!("Merge into {} anyway", pull.base_branch)),
        })
    }

    /// The comment box's buttons; `None` until the pull request is read.
    pub fn comment_bar(&self) -> Option<CommentBar> {
        let pull = self.read()?;
        let running = self.running();
        Some(CommentBar {
            label: match running {
                Some(WirePullRequestAction::Comment { .. }) => "Commenting…",
                Some(WirePullRequestAction::Close { .. }) => "Closing…",
                _ => COMMENT_LABEL,
            },
            free: running.is_none(),
            can_close: pull.merging.is_some(),
        })
    }

    /// Why the last thing done to the open pull request failed.
    pub fn action_problem(&self) -> Option<&str> {
        self.acts
            .problems
            .get(&self.open_key()?)
            .map(String::as_str)
    }

    fn running(&self) -> Option<&WirePullRequestAction> {
        let running = self.acts.running.get(&self.open_key()?)?;
        Some(&running.action)
    }

    /// The method a merge uses: the one picked here, else the
    /// repository's first.
    fn merge_method(&self) -> Option<WireMergeMethod> {
        let methods = &self.read()?.merging.as_ref()?.methods;
        self.method
            .filter(|method| methods.contains(method))
            .or_else(|| methods.first().copied())
            // Nothing to pick: the button says why it is locked.
            .or(Some(WireMergeMethod::Merge))
    }

    /// Merge with `method` from now on.
    pub fn choose_method(&mut self, method: WireMergeMethod) {
        self.method = Some(method);
    }

    /// Merge the open pull request, if it can be: what to ask for. With
    /// `anyway`, also when only the one it is based on should go first.
    pub fn merge(&mut self, anyway: bool) -> Option<PullRequestRequest> {
        let merging = self.read()?.merging.as_ref()?;
        match merging.blocked {
            None => {}
            Some(WireMergeBlock::StackedOn {
                mergeable: true, ..
            }) if anyway => {}
            Some(_) => return None,
        }
        let action = WirePullRequestAction::Merge {
            method: self.merge_method()?,
            head_oid: merging.head_oid.clone(),
        };
        self.start(action)
    }

    /// Have GitHub merge it once it can (`on`), or not after all.
    pub fn set_merge_when_ready(&mut self, on: bool) -> Option<PullRequestRequest> {
        let merging = self.read()?.merging.as_ref()?;
        let action = match (merging.when_ready, on) {
            (WireMergeWhenReady::Off, true) => WirePullRequestAction::MergeWhenReady {
                method: self.merge_method()?,
                head_oid: merging.head_oid.clone(),
            },
            (WireMergeWhenReady::On, false) => WirePullRequestAction::CancelMergeWhenReady,
            _ => return None,
        };
        self.start(action)
    }

    /// Comment `text`, unless it is blank.
    pub fn comment(&mut self, text: &str) -> Option<PullRequestRequest> {
        let body = text.trim().to_owned();
        self.read()?;
        if body.is_empty() {
            return None;
        }
        self.start(WirePullRequestAction::Comment { body })
    }

    /// Close it without merging, with `text` as a comment unless it is
    /// blank.
    pub fn close(&mut self, text: &str) -> Option<PullRequestRequest> {
        self.read()?.merging.as_ref()?;
        let body = text.trim().to_owned();
        self.start(WirePullRequestAction::Close { body })
    }

    /// Note that `action` runs on the open pull request; `None` while
    /// another does.
    fn start(&mut self, action: WirePullRequestAction) -> Option<PullRequestRequest> {
        let key = self.open_key()?;
        let repository = self.read()?.repository.clone();
        if self.acts.running.contains_key(&key) {
            return None;
        }
        self.acts.problems.remove(&key);
        self.acts.running.insert(
            key,
            Running {
                action: action.clone(),
                done: false,
            },
        );
        Some(PullRequestRequest {
            thread_id: key.0,
            repository,
            number: key.1,
            action,
        })
    }

    /// What became of what was asked of pull request `key`. Done, it
    /// counts as running until a read shows it; its comment is taken out
    /// of the box. Not done, the problem says why and the text stays.
    pub fn acted(&mut self, key: PullRequestKey, outcome: CommandOutcome) {
        let problem = match outcome {
            CommandOutcome::Accepted | CommandOutcome::Created(_) => None,
            CommandOutcome::Rejected(reason)
            | CommandOutcome::Failed(reason)
            | CommandOutcome::NotSent(reason) => Some(reason),
            CommandOutcome::Unknown(reason) => Some(format!(
                "The connection was lost before GitHub answered; check whether it went through ({reason})"
            )),
        };
        if let Some(problem) = problem {
            self.acts.running.remove(&key);
            self.acts.problems.insert(key, problem);
            return;
        }
        let Some(running) = self.acts.running.get_mut(&key) else {
            return;
        };
        running.done = true;
        if let WirePullRequestAction::Comment { body } | WirePullRequestAction::Close { body } =
            &running.action
        {
            let body = body.clone();
            if self.acts.boxed == Some(key) {
                self.acts.sent = Some(body);
            } else if self
                .acts
                .drafts
                .get(&key)
                .is_some_and(|draft| draft.trim() == body)
            {
                self.acts.drafts.remove(&key);
            }
        }
        // Only the open one is read again.
        if self.open_key() != Some(key) {
            self.acts.running.remove(&key);
        }
    }

    /// Keep the comment box, which holds `text`, on the pull request open:
    /// what it should hold instead, if anything. Each pull request has its
    /// own comment, kept while others show; one GitHub has taken leaves the
    /// box, whether or not the box was in sight then.
    pub fn follow_box(&mut self, text: &str) -> Option<String> {
        let sent = self.acts.sent.take();
        let taken = sent.is_some_and(|sent| sent == text.trim());
        let open = self.open_key();
        if self.acts.boxed == open {
            return taken.then(String::new);
        }
        if let Some(was) = self.acts.boxed
            && !taken
            && !text.trim().is_empty()
        {
            self.acts.drafts.insert(was, text.to_owned());
        }
        self.acts.boxed = open;
        Some(
            open.and_then(|key| self.acts.drafts.remove(&key))
                .unwrap_or_default(),
        )
    }
}

/// "1 thread", "2 threads".
fn counted(count: u64, noun: &str) -> String {
    match count {
        1 => format!("1 {noun}"),
        n => format!("{n} {noun}s"),
    }
}

fn pushed(count: usize) -> String {
    format!("pushed {}", counted(count as u64, "commit"))
}

/// The theme's tone nearest a label's GitHub colour (six hex digits, no
/// `#`), by hue: red, yellow, green, blue, purple; `None` for a grey one
/// or a colour GitHub should not send.
fn label_tone(hex: &str) -> Option<Tone> {
    if hex.len() != 6 {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    let channel = |shift: u32| f64::from((value >> shift) & 0xff) / 255.0;
    let (r, g, b) = (channel(16), channel(8), channel(0));
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let chroma = max - min;
    if chroma < 0.15 {
        return None;
    }
    let hue = if max == r {
        60.0 * ((g - b) / chroma).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / chroma + 2.0)
    } else {
        60.0 * ((r - g) / chroma + 4.0)
    };
    Some(match hue {
        h if !(20.0..330.0).contains(&h) => Tone::Error,
        h if h < 70.0 => Tone::Warning,
        h if h < 170.0 => Tone::Success,
        h if h < 245.0 => Tone::Accent,
        _ => Tone::Merged,
    })
}

/// A login's first letter, upper-cased, for an avatar.
fn initial(login: Option<&str>) -> String {
    login
        .and_then(|login| login.chars().next())
        .map_or_else(|| "?".to_owned(), |first| first.to_uppercase().collect())
}

/// A pull request's state's tone, for its icon; none for a draft.
fn state_tone(state: WirePullRequestState) -> Option<Tone> {
    match state {
        WirePullRequestState::Open => Some(Tone::Success),
        WirePullRequestState::Draft => None,
        WirePullRequestState::Merged => Some(Tone::Merged),
        WirePullRequestState::Closed => Some(Tone::Error),
    }
}

fn state_word(state: WirePullRequestState) -> (&'static str, Option<Tone>) {
    let word = match state {
        WirePullRequestState::Open => "Open",
        WirePullRequestState::Draft => "Draft",
        WirePullRequestState::Merged => "Merged",
        WirePullRequestState::Closed => "Closed",
    };
    (word, state_tone(state))
}

/// Where a reviewer stands.
fn standing(verdict: WireVerdict) -> Standing {
    match verdict {
        WireVerdict::Approved => Standing::Approved,
        WireVerdict::ChangesRequested => Standing::Word("changes requested", Some(Tone::Warning)),
        WireVerdict::Requested => Standing::Word("pending", None),
        WireVerdict::Commented => Standing::Word("commented", None),
        WireVerdict::Dismissed => Standing::Word("dismissed", None),
    }
}

/// What a row says of its reviews, checks and comments, after who and
/// when: "draft", "approved", "1 failing", "2" (comments). Merged or
/// closed, only its comments still matter.
fn status_parts(pull: &WirePullRequestSummary) -> Vec<MetaPart> {
    let mut parts = Vec::new();
    let open = matches!(
        pull.state,
        WirePullRequestState::Open | WirePullRequestState::Draft
    );
    if pull.state == WirePullRequestState::Draft {
        parts.push(MetaPart::plain("draft"));
    }
    if open {
        match pull.review {
            Some(WireReviewDecision::Approved) => parts.push(MetaPart::marked(
                "approved",
                MetaIcon::Check,
                Some(Tone::Success),
            )),
            Some(WireReviewDecision::ChangesRequested) => {
                parts.push(MetaPart::plain("changes requested").toned(Tone::Warning));
            }
            Some(WireReviewDecision::ReviewRequired) | None => {}
        }
        match pull.checks {
            Some(WireChecks::Passing) => parts.push(
                MetaPart::marked("checks", MetaIcon::Check, Some(Tone::Success))
                    .toned(Tone::Success),
            ),
            Some(WireChecks::Failing) => parts.push(
                MetaPart::marked(
                    if pull.failing_checks > 0 {
                        format!("{} failing", pull.failing_checks)
                    } else {
                        "checks failing".to_owned()
                    },
                    MetaIcon::Cross,
                    Some(Tone::Error),
                )
                .toned(Tone::Error),
            ),
            Some(WireChecks::Pending) => parts.push(MetaPart::marked(
                "running",
                MetaIcon::Pending,
                Some(Tone::Accent),
            )),
            None => {}
        }
    }
    if pull.comments > 0 {
        parts.push(MetaPart::marked(
            pull.comments.to_string(),
            MetaIcon::Comment,
            None,
        ));
    }
    parts
}

/// The checks as one line: "✗ 4 checks  lint failed  1 failing",
/// "4 checks  running  2 of 4", "✓ 4 checks  passed"; `None` without any.
fn checks_line(pull: &WirePullRequestOverview) -> Option<MergeRow> {
    let runs = &pull.check_runs;
    let rollup = pull.checks;
    if runs.is_empty() && rollup.is_none() {
        return None;
    }
    let failed: Vec<&str> = runs
        .iter()
        .filter(|check| check.state == WireCheckState::Failed)
        .map(|check| check.name.as_str())
        .collect();
    let running = runs
        .iter()
        .filter(|check| check.state == WireCheckState::Pending)
        .count();
    let (icon, tone, detail, state) = if !failed.is_empty() || rollup == Some(WireChecks::Failing) {
        let detail = match failed[..] {
            [] => String::new(),
            [one] => format!("{one} failed"),
            [one, two] => format!("{one}, {two} failed"),
            [one, two, ref more @ ..] => format!("{one}, {two} and {} more failed", more.len()),
        };
        let state = match failed.len() {
            0 => "failing".to_owned(),
            n => format!("{n} failing"),
        };
        (MetaIcon::Cross, Tone::Error, detail, state)
    } else if running > 0 || rollup == Some(WireChecks::Pending) {
        let state = format!("{} of {}", runs.len() - running, runs.len());
        (MetaIcon::Pending, Tone::Accent, "running".to_owned(), state)
    } else {
        (
            MetaIcon::Check,
            Tone::Success,
            String::new(),
            "passed".to_owned(),
        )
    };
    Some(MergeRow {
        icon: Some(icon),
        tone,
        title: match runs.len() {
            0 => "Checks".to_owned(),
            n => counted(n as u64, "check"),
        },
        detail,
        state,
        state_tone: Some(tone),
        click: (!runs.is_empty()).then_some(MergeRowClick::ToggleChecks),
    })
}
fn check_row(check: &WireCheck) -> CheckRow {
    let (icon, tone, state) = match check.state {
        WireCheckState::Passed => (MetaIcon::Check, Tone::Success, "passed"),
        WireCheckState::Failed => (MetaIcon::Cross, Tone::Error, "failed"),
        WireCheckState::Pending => (MetaIcon::Pending, Tone::Accent, "running"),
        WireCheckState::Skipped => (MetaIcon::Check, Tone::Info, "skipped"),
        WireCheckState::Neutral => (MetaIcon::Check, Tone::Info, "neutral"),
        WireCheckState::Cancelled => (MetaIcon::Cross, Tone::Info, "cancelled"),
    };
    CheckRow {
        name: check.name.clone(),
        group: check.group.clone(),
        icon,
        tone,
        state,
        url: check.url.clone(),
    }
}

/// Thread `thread`'s panel, signed in as `octocat`, for the gallery and
/// tests: two open pull requests from its worktree's branches (the newer a
/// draft built on the one checked out), a closed one and a merged one.
pub fn fixture(thread: ThreadId, now: u64) -> PullRequestPanel {
    use oneiric_protocol::pull_requests::WireListedPullRequest;
    let hour = 3_600_000;
    let pull = |number: u64, title: &str, state, author: &str, base: &str, head: &str| {
        WirePullRequestSummary {
            number,
            title: title.into(),
            url: format!("https://github.com/acme/web/pull/{number}"),
            state,
            author: Some(author.into()),
            created_at_ms: Some(now - 2 * hour),
            review: None,
            checks: None,
            failing_checks: 0,
            comments: 0,
            base_branch: base.into(),
            head_branch: head.into(),
        }
    };
    let mut ours = pull(
        31,
        "Rate-limit /api/export",
        WirePullRequestState::Open,
        "octocat",
        "eng-410-redis-client",
        "eng-412-rate-limit",
    );
    ours.review = Some(WireReviewDecision::Approved);
    ours.checks = Some(WireChecks::Failing);
    ours.failing_checks = 1;
    ours.comments = 2;
    let mut above = pull(
        34,
        "Rate-limit /api/reports",
        WirePullRequestState::Draft,
        "claude-bot",
        "eng-412-rate-limit",
        "eng-414-reports",
    );
    above.created_at_ms = Some(now - 20 * 60_000);
    above.checks = Some(WireChecks::Pending);
    let mut closed = pull(
        27,
        "Rate-limit with an in-memory counter",
        WirePullRequestState::Closed,
        "octocat",
        "main",
        "eng-412-rate-limit",
    );
    closed.created_at_ms = Some(now - 50 * hour);
    let mut merged = pull(
        24,
        "Move the export route to its own module",
        WirePullRequestState::Merged,
        "octocat",
        "main",
        "eng-411-export-route",
    );
    merged.created_at_ms = Some(now - 80 * hour);
    merged.checks = Some(WireChecks::Passing);
    let listed = |pull_request: WirePullRequestSummary| WireListedPullRequest {
        checked_out: pull_request.number == 31,
        pull_request,
    };
    let mut panel = PullRequestPanel::default();
    panel.set_login(Some("octocat".into()));
    panel.show(Some(thread));
    panel.set_list(
        thread,
        WirePullRequestList {
            repository: Some(WireGithubRepository {
                owner: "acme".into(),
                name: "web".into(),
            }),
            pull_requests: [above, ours, closed, merged].map(listed).into(),
            read_at_ms: Some(now),
            problem: None,
        },
    );
    panel
}

/// The fixture panel with #31 open and read, as board 6 draws it: a check
/// fails, two threads wait, and #29 merges first.
pub fn fixture_open(thread: ThreadId, now: u64) -> PullRequestPanel {
    use oneiric_protocol::git::{WireChangeKind, WireChangedFile, WireStaging};
    use oneiric_protocol::pull_requests::{
        WireIssueRef, WireLabel, WireMerging, WirePullRequestCommit, WirePullRequestStack,
        WireReviewer, WireStackedPullRequest,
    };
    let minute = 60_000;
    let mut panel = fixture(thread, now);
    panel.open(31);
    let check = |name: &str, state, run: u64| WireCheck {
        name: name.into(),
        group: Some("ci".into()),
        state,
        url: Some(format!("https://github.com/acme/web/actions/runs/{run}")),
    };
    let commit = |oid: &str, headline: &str, ago: u64| WirePullRequestCommit {
        author: Some("octocat".into()),
        at_ms: Some(now - ago * minute),
        oid: oid.into(),
        short_oid: oid.into(),
        headline: headline.into(),
    };
    let commits = vec![
        commit("c19e0a4", "Add Redis-backed rate limiter", 120),
        commit("8d2b771", "Wire limiter into /api/export", 118),
    ];
    let review_thread = |path: &str, line, replies, body: &str| WireReviewThread {
        path: path.into(),
        line: Some(line),
        resolved: false,
        author: Some("ana-r".into()),
        body: body.into(),
        replies,
    };
    let file = |path: &str, kind, added, removed| WireChangedFile {
        path: path.into(),
        from: None,
        kind,
        added: Some(added),
        removed: Some(removed),
        staging: WireStaging::Unstaged,
    };
    let stacked = |number, title: &str| WireStackedPullRequest {
        number,
        title: title.into(),
    };
    let mut activity: Vec<WireActivity> =
        commits.iter().cloned().map(WireActivity::Commit).collect();
    activity.push(WireActivity::Review {
        author: Some("ana-r".into()),
        at_ms: Some(now - 12 * minute),
        verdict: WireVerdict::Approved,
        body: String::new(),
        comments: 2,
        threads: vec![
            review_thread(
                "src/server/routes/export.ts",
                21,
                2,
                "Should the window come from config? Reports will want a different one.",
            ),
            review_thread(
                "src/server/middleware/rateLimit.ts",
                9,
                0,
                "Nit: name the prefix so reports can share it.",
            ),
        ],
        url: "https://github.com/acme/web/pull/31#pullrequestreview-1".into(),
    });
    panel.set_view(
        thread,
        31,
        WirePullRequestView {
            pull_request: Some(WirePullRequestOverview {
                repository: WireGithubRepository {
                    owner: "acme".into(),
                    name: "web".into(),
                },
                number: 31,
                title: "Rate-limit /api/export".into(),
                url: "https://github.com/acme/web/pull/31".into(),
                state: WirePullRequestState::Open,
                author: Some("octocat".into()),
                created_at_ms: Some(now - 120 * minute),
                additions: 137,
                deletions: 2,
                changed_files: 3,
                commits: 2,
                comments: 4,
                base_branch: "eng-410-redis-client".into(),
                head_branch: "eng-412-rate-limit".into(),
                stack: Some(WirePullRequestStack {
                    base: "main".into(),
                    pull_requests: vec![
                        stacked(29, "Add Redis client and health check"),
                        stacked(31, "Rate-limit /api/export"),
                        stacked(34, "Rate-limit /api/reports"),
                    ],
                }),
                mergeable: Some(true),
                merging: Some(WireMerging {
                    head_oid: "8d2b771e0c0f4b1f9b3c1c0d5a7e6f4b2a190817".into(),
                    blocked: Some(WireMergeBlock::StackedOn {
                        number: 29,
                        mergeable: true,
                    }),
                    methods: vec![
                        WireMergeMethod::Squash,
                        WireMergeMethod::Merge,
                        WireMergeMethod::Rebase,
                    ],
                    when_ready: WireMergeWhenReady::Unavailable,
                }),
                unresolved_threads: 2,
                unresolved_from: vec!["ana-r".into()],
                review: Some(WireReviewDecision::Approved),
                reviewers: vec![
                    WireReviewer {
                        name: "ana-r".into(),
                        verdict: WireVerdict::Approved,
                    },
                    WireReviewer {
                        name: "mo-k".into(),
                        verdict: WireVerdict::Requested,
                    },
                ],
                assignees: vec!["octocat".into()],
                labels: vec![
                    WireLabel {
                        name: "backend".into(),
                        color: "1d76db".into(),
                    },
                    WireLabel {
                        name: "rate-limits".into(),
                        color: "fbca04".into(),
                    },
                ],
                milestone: Some("Q1 hardening".into()),
                closing_issues: vec![WireIssueRef {
                    number: 12,
                    title: "Limit exports".into(),
                    url: "https://github.com/acme/web/issues/12".into(),
                }],
                body: "## Summary\n\n- Redis-backed limiter, 10 requests per minute per org\n- 429 with `Retry-After` in seconds\n- Builds on the Redis client from #29\n\n## Testing\n\n`pnpm vitest rateLimit` · 6 passed".into(),
                checks: Some(WireChecks::Failing),
                check_runs: vec![
                    check("lint", WireCheckState::Failed, 1),
                    check("test", WireCheckState::Passed, 2),
                    check("build", WireCheckState::Passed, 3),
                    check("e2e", WireCheckState::Passed, 4),
                ],
                commit_log: commits,
                files: vec![
                    file(
                        "src/server/middleware/rateLimit.ts",
                        WireChangeKind::Added,
                        96,
                        0,
                    ),
                    file(
                        "src/server/middleware/rateLimit.test.ts",
                        WireChangeKind::Added,
                        38,
                        0,
                    ),
                    file(
                        "src/server/routes/export.ts",
                        WireChangeKind::Modified,
                        3,
                        2,
                    ),
                ],
                activity,
                earlier_activity: false,
            }),
            read_at_ms: Some(now),
            problem: None,
        },
    );
    panel
}

/// The fixture panel with `change` made to what was read of #31.
fn fixture_with(
    thread: ThreadId,
    now: u64,
    change: impl FnOnce(&mut WirePullRequestOverview),
) -> PullRequestPanel {
    let mut panel = fixture_open(thread, now);
    if let Some((number, mut view)) = panel.view.clone()
        && let Some(pull) = view.pull_request.as_mut()
    {
        change(pull);
        panel.set_view(thread, number, view);
    }
    panel
}

/// The fixture panel with #31 open and ready to merge: approved, checks
/// green, threads resolved, a comment being written.
pub fn fixture_ready(thread: ThreadId, now: u64) -> PullRequestPanel {
    let mut panel = fixture_with(thread, now, |pull| {
        pull.checks = Some(WireChecks::Passing);
        for check in &mut pull.check_runs {
            check.state = WireCheckState::Passed;
        }
        pull.base_branch = "main".into();
        pull.stack = None;
        pull.unresolved_threads = 0;
        pull.unresolved_from.clear();
        pull.body = "Redis-backed limiter, 10 requests per minute per org.".into();
        if let Some(merging) = &mut pull.merging {
            merging.blocked = None;
            merging.when_ready = WireMergeWhenReady::Off;
        }
        for item in &mut pull.activity {
            if let WireActivity::Review { threads, .. } = item {
                for thread in threads {
                    thread.resolved = true;
                }
            }
        }
    });
    panel.toggle_checks();
    panel
        .acts
        .drafts
        .insert((thread, 31), "Merging this before the reports one.".into());
    panel
}

/// The fixture panel with #31 open, merged: no checks, a short
/// description, its activity in view, for the gallery.
pub fn fixture_merged(thread: ThreadId, now: u64) -> PullRequestPanel {
    let minute = 60_000;
    fixture_with(thread, now, |pull| {
        pull.state = WirePullRequestState::Merged;
        pull.mergeable = None;
        pull.merging = None;
        pull.stack = None;
        pull.unresolved_threads = 0;
        pull.unresolved_from.clear();
        pull.labels.clear();
        pull.milestone = None;
        pull.body = "Redis-backed limiter, 10 requests per minute per org.".into();
        pull.checks = None;
        pull.check_runs.clear();
        pull.review = None;
        pull.activity.extend([
            WireActivity::Comment {
                author: Some("mo-k".into()),
                at_ms: Some(now - 8 * minute),
                body: "Thanks, **merging** once CI is green.".into(),
                url: "https://github.com/acme/web/pull/31#issuecomment-2".into(),
            },
            WireActivity::Merged {
                actor: Some("mo-k".into()),
                at_ms: Some(now - 5 * minute),
                into: "eng-410-redis-client".into(),
            },
        ]);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;
    const THREAD: ThreadId = ThreadId::new(1);

    fn rows(panel: &PullRequestPanel) -> Vec<ListRow> {
        match panel.body(NOW) {
            ListBody::Rows(rows) => rows,
            ListBody::Empty(text) => panic!("expected rows, got {text}"),
        }
    }

    fn words(pull: &PullRow) -> Vec<String> {
        pull.meta.iter().map(|part| part.text.clone()).collect()
    }

    #[test]
    fn the_threads_pull_requests_are_grouped_by_state() {
        let rows = rows(&fixture(THREAD, NOW));
        let outline: Vec<String> = rows
            .iter()
            .map(|row| match row {
                ListRow::Section { title, count } => format!("{title} {count}"),
                ListRow::Pull(pull) => pull.number_label.clone(),
                ListRow::Problem(text) => text.clone(),
            })
            .collect();
        assert_eq!(
            outline,
            ["Open 2", "#34", "#31", "Closed 1", "#27", "Merged 1", "#24"]
        );
        let pulls: Vec<PullRow> = rows
            .into_iter()
            .filter_map(|row| match row {
                ListRow::Pull(pull) => Some(pull),
                _ => None,
            })
            .collect();
        assert_eq!(words(&pulls[0]), ["claude-bot · 20m", "draft", "running"]);
        assert_eq!(words(&pulls[1]), ["you · 2h", "approved", "1 failing", "2"]);
        assert_eq!(pulls[1].meta[2].tone, Some(Tone::Error));
        // Its checks no longer matter once it is merged.
        assert_eq!(words(&pulls[3]), ["you · 3d"]);
        let checked_out: Vec<u64> = pulls
            .iter()
            .filter(|pull| pull.checked_out)
            .map(|pull| pull.number)
            .collect();
        assert_eq!(checked_out, [31]);
    }

    #[test]
    fn the_list_says_why_it_is_empty() {
        let empty = |panel: &PullRequestPanel| match panel.body(NOW) {
            ListBody::Empty(text) => text,
            ListBody::Rows(rows) => panic!("expected no rows, got {rows:?}"),
        };
        let mut panel = PullRequestPanel::default();
        assert_eq!(empty(&panel), NO_THREAD_LABEL);
        panel.show(Some(THREAD));
        assert_eq!(empty(&panel), LOADING_LABEL);
        let mut list = fixture(THREAD, NOW).list.unwrap();
        list.pull_requests.clear();
        let repository = list.repository.take();
        panel.set_list(THREAD, list.clone());
        assert_eq!(empty(&panel), NOT_ON_GITHUB_LABEL);
        list.repository = repository;
        panel.set_list(THREAD, list.clone());
        assert_eq!(empty(&panel), NO_PULL_REQUESTS_LABEL);
        list.read_at_ms = None;
        list.problem = Some("gh is not signed in".into());
        panel.set_list(THREAD, list);
        assert_eq!(empty(&panel), "gh is not signed in");
    }

    #[test]
    fn a_failed_read_says_so_over_what_was_read() {
        let mut panel = fixture(THREAD, NOW);
        let mut list = panel.list.clone().unwrap();
        list.problem = Some("error connecting to api.github.com".into());
        panel.set_list(THREAD, list);
        assert_eq!(
            rows(&panel)[0],
            ListRow::Problem("error connecting to api.github.com".into())
        );
    }

    #[test]
    fn opening_one_follows_it_and_another_thread_closes_it() {
        let mut panel = fixture(THREAD, NOW);
        assert_eq!(panel.follow(), (Some(THREAD), None));
        panel.open(31);
        assert_eq!(panel.follow(), (Some(THREAD), Some(31)));
        assert_eq!(
            panel.open_title().as_deref(),
            Some("Rate-limit /api/export")
        );
        assert!(panel.overview(NOW).is_empty(), "nothing until it is read");
        assert_eq!((panel.merge_bar(), panel.comment_bar()), (None, None));
        // What another pull request's read brings is not shown.
        let view = fixture_open(THREAD, NOW).view.unwrap().1;
        panel.set_view(THREAD, 34, view.clone());
        assert!(panel.overview(NOW).is_empty());
        panel.set_view(THREAD, 31, view);
        assert!(!panel.overview(NOW).is_empty());
        panel.select_tab(PullRequestTab::Commits);
        // The next one in its stack opens on its conversation.
        panel.open(29);
        assert_eq!(panel.follow(), (Some(THREAD), Some(29)));
        assert_eq!(panel.tab(), PullRequestTab::Conversation);
        assert_eq!(panel.open_title().as_deref(), Some("#29"));
        panel.back();
        assert_eq!(panel.follow(), (Some(THREAD), None));
        panel.open(31);
        panel.show(Some(ThreadId::new(2)));
        assert_eq!(panel.follow(), (Some(ThreadId::new(2)), None));
        panel.show(None);
        assert_eq!(panel.follow(), (None, None));
    }

    fn header(panel: &PullRequestPanel) -> OverviewHeader {
        match panel.overview(NOW).into_iter().next() {
            Some(OverviewItem::Header(header)) => header,
            item => panic!("expected the header first, got {item:?}"),
        }
    }

    fn merge_lines(panel: &PullRequestPanel) -> Vec<String> {
        panel
            .overview(NOW)
            .into_iter()
            .filter_map(|item| match item {
                OverviewItem::Merge(row) => {
                    Some(format!("{} | {} | {}", row.title, row.detail, row.state))
                }
                OverviewItem::Check(check) => Some(format!("- {} {}", check.name, check.state)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_header_names_the_branches_the_stack_and_the_tabs() {
        let header = header(&fixture_open(THREAD, NOW));
        assert_eq!(header.state, ("Open", Some(Tone::Success)));
        assert_eq!(header.opened, "you opened 2h ago");
        assert_eq!(header.initial, "O");
        assert_eq!(
            (header.additions.as_str(), header.deletions.as_str()),
            ("+137", "−2")
        );
        let stack: Vec<(&str, bool)> = header
            .stack
            .iter()
            .map(|step| (step.label.as_str(), step.current))
            .collect();
        assert_eq!(
            stack,
            [
                ("main", false),
                ("#29", false),
                ("#31", true),
                ("#34", false)
            ]
        );
        assert_eq!(
            header.tabs,
            [
                (PullRequestTab::Conversation, Some(4), true),
                (PullRequestTab::Commits, Some(2), false),
                (PullRequestTab::Changes, Some(3), false),
            ]
        );
    }

    #[test]
    fn the_conversation_runs_from_the_details_to_the_activity() {
        let items = fixture_open(THREAD, NOW).overview(NOW);
        let sections: Vec<(&str, bool)> = items
            .iter()
            .filter_map(|item| match item {
                OverviewItem::Section { title, line } => Some((*title, *line)),
                _ => None,
            })
            .collect();
        assert_eq!(
            sections,
            [
                ("Details", false),
                ("Description", true),
                ("Merge", true),
                ("Activity", true)
            ]
        );
        let values = |wanted: &str| {
            items
                .iter()
                .find_map(|item| match item {
                    OverviewItem::Detail { label, values } if *label == wanted => {
                        Some(values.clone())
                    }
                    _ => None,
                })
                .unwrap()
        };
        let reviewers = values("Reviewers");
        assert_eq!(reviewers[0].text, "ana-r");
        let standings: Vec<Option<Standing>> = reviewers
            .iter()
            .map(|chip| match chip.kind {
                ChipKind::Person { verdict, .. } => verdict,
                _ => None,
            })
            .collect();
        assert_eq!(
            standings,
            [
                Some(Standing::Approved),
                Some(Standing::Word("pending", None))
            ]
        );
        assert_eq!(values("Assignees")[0].text, "you");
        assert_eq!(values("Issue")[1].text, "closes on merge");
        let activity: Vec<ActivityRow> = items
            .into_iter()
            .filter_map(|item| match item {
                OverviewItem::Activity(row) => Some(row),
                _ => None,
            })
            .collect();
        let said: Vec<String> = activity
            .iter()
            .map(|row| {
                format!(
                    "{} {} {}",
                    row.actor,
                    row.action,
                    row.age.as_deref().unwrap_or_default()
                )
            })
            .collect();
        assert_eq!(
            said,
            [
                "you pushed 2 commits 1h",
                "ana-r approved with 2 comments 12m"
            ]
        );
        assert_eq!(activity[0].commits.len(), 2);
        let threads: Vec<(&str, &str)> = activity[1]
            .threads
            .iter()
            .map(|thread| (thread.place.as_str(), thread.note.as_str()))
            .collect();
        assert_eq!(
            threads,
            [
                ("export.ts:21", "2 replies · unresolved"),
                ("rateLimit.ts:9", "no replies · unresolved")
            ]
        );
    }

    #[test]
    fn the_merge_section_says_what_it_waits_for() {
        let mut panel = fixture_open(THREAD, NOW);
        assert_eq!(
            merge_lines(&panel),
            [
                "4 checks | lint failed | 1 failing",
                "2 threads | from ana-r | unresolved",
                "#29 | merges first | waiting",
                "No conflicts | with eng-410-redis-client | clean",
            ]
        );
        panel.toggle_checks();
        assert_eq!(
            merge_lines(&panel)[1..5],
            [
                "- lint failed",
                "- test passed",
                "- build passed",
                "- e2e passed"
            ]
        );

        let running = fixture_with(THREAD, NOW, |pull| {
            pull.checks = Some(WireChecks::Pending);
            pull.check_runs[0].state = WireCheckState::Pending;
            pull.unresolved_threads = 0;
            pull.review = Some(WireReviewDecision::ReviewRequired);
            pull.mergeable = Some(false);
            pull.merging.as_mut().unwrap().blocked = Some(WireMergeBlock::Conflicts);
        });
        assert_eq!(
            merge_lines(&running),
            [
                "4 checks | running | 3 of 4",
                "Review | required | waiting",
                "Conflicts | with eng-410-redis-client | blocked",
            ]
        );
    }

    #[test]
    fn the_other_tabs_list_its_commits_and_its_files() {
        let mut panel = fixture_with(THREAD, NOW, |pull| pull.changed_files = 5);
        panel.select_tab(PullRequestTab::Commits);
        let commits: Vec<String> = panel
            .overview(NOW)
            .into_iter()
            .filter_map(|item| match item {
                OverviewItem::Commit(commit) => {
                    Some(format!("{} {}", commit.short_oid, commit.author))
                }
                _ => None,
            })
            .collect();
        assert_eq!(commits, ["c19e0a4 you", "8d2b771 you"]);
        panel.select_tab(PullRequestTab::Changes);
        let items = panel.overview(NOW);
        let files: Vec<&str> = items
            .iter()
            .filter_map(|item| match item {
                OverviewItem::File(_, file) => Some(file.name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(files, ["rateLimit.ts", "rateLimit.test.ts", "export.ts"]);
        assert_eq!(
            items.last(),
            Some(&OverviewItem::Note("2 more on GitHub.".into()))
        );
    }

    #[test]
    fn the_merge_button_says_what_it_does_or_why_not() {
        let blocked = fixture_open(THREAD, NOW).merge_bar().unwrap();
        assert_eq!(blocked.label, "Squash and merge");
        assert_eq!(blocked.blocked.as_deref(), Some("#29 merges first"));
        assert!(fixture_open(THREAD, NOW).merge(false).is_none());

        let mut panel = fixture_ready(THREAD, NOW);
        assert_eq!(panel.merge_bar().unwrap().blocked, None);
        panel.choose_method(WireMergeMethod::Rebase);
        assert_eq!(panel.merge_bar().unwrap().label, "Rebase and merge");
        assert_eq!(panel.merge_bar().unwrap().anyway, None, "nothing to skip");
        let request = panel.merge(false).unwrap();
        assert_eq!((request.thread_id, request.number), (THREAD, 31));
        assert_eq!(
            request.action,
            WirePullRequestAction::Merge {
                method: WireMergeMethod::Rebase,
                head_oid: "8d2b771e0c0f4b1f9b3c1c0d5a7e6f4b2a190817".into()
            }
        );
        assert_eq!(panel.merge_bar().unwrap().label, "Merging…");
        assert!(panel.merge(false).is_none(), "one at a time");
        assert!(panel.comment("Hi").is_none());

        // Done, it waits for the read that shows it merged.
        panel.acted((THREAD, 31), CommandOutcome::Accepted);
        assert_eq!(panel.merge_bar().unwrap().label, "Merging…");
        let merged = fixture_merged(THREAD, NOW).view.unwrap().1;
        panel.set_view(THREAD, 31, merged);
        assert_eq!(panel.merge_bar(), None);
        assert!(panel.comment_bar().unwrap().free);
        assert!(!panel.comment_bar().unwrap().can_close);
    }

    /// The one under it may be a branch that lives on (a release's), so
    /// going first is offered, by name, where GitHub would allow it.
    #[test]
    fn one_that_should_wait_can_be_merged_into_its_base_anyway() {
        let mut panel = fixture_open(THREAD, NOW);
        assert_eq!(
            panel.merge_bar().unwrap().anyway.as_deref(),
            Some("Merge into eng-410-redis-client anyway")
        );
        assert!(panel.merge(true).is_some());

        let mut conflicts = fixture_with(THREAD, NOW, |pull| {
            pull.merging.as_mut().unwrap().blocked = Some(WireMergeBlock::StackedOn {
                number: 29,
                mergeable: false,
            });
        });
        assert_eq!(conflicts.merge_bar().unwrap().anyway, None);
        assert_eq!(conflicts.merge(true), None);
    }

    #[test]
    fn a_refused_merge_says_why_until_the_next_try() {
        let mut panel = fixture_ready(THREAD, NOW);
        panel.merge(false).unwrap();
        panel.acted(
            (THREAD, 31),
            CommandOutcome::Failed("Head branch was modified".into()),
        );
        assert_eq!(panel.action_problem(), Some("Head branch was modified"));
        assert_eq!(panel.merge_bar().unwrap().label, "Squash and merge");
        panel.merge(false).unwrap();
        assert_eq!(panel.action_problem(), None);
    }

    #[test]
    fn merge_when_ready_is_githubs_auto_merge() {
        let mut panel = fixture_ready(THREAD, NOW);
        assert_eq!(panel.set_merge_when_ready(false), None, "off already");
        let on = panel.set_merge_when_ready(true).unwrap();
        assert!(matches!(
            on.action,
            WirePullRequestAction::MergeWhenReady {
                method: WireMergeMethod::Squash,
                ..
            }
        ));
        assert!(panel.merge_bar().unwrap().when_ready, "shown at once");
        let locked = fixture_open(THREAD, NOW);
        assert!(locked.merge_bar().unwrap().when_ready_locked.is_some());
    }

    #[test]
    fn a_comment_leaves_the_box_only_once_github_has_it() {
        let key = (THREAD, 31);
        let mut panel = fixture_open(THREAD, NOW);
        assert_eq!(panel.follow_box("").as_deref(), Some(""));
        assert_eq!(panel.comment("  \n"), None);
        let request = panel.comment(" Looks good ").unwrap();
        assert_eq!(
            request.action,
            WirePullRequestAction::Comment {
                body: "Looks good".into()
            }
        );
        assert_eq!(request.repository.name, "web");
        assert_eq!(panel.comment_bar().unwrap().label, "Commenting…");
        panel.acted(key, CommandOutcome::Failed("offline".into()));
        assert_eq!(panel.follow_box(" Looks good "), None, "it stays");

        panel.comment("Looks good").unwrap();
        panel.acted(key, CommandOutcome::Accepted);
        assert_eq!(panel.follow_box("Looks good").as_deref(), Some(""));

        // What was typed since is not what was sent.
        panel.set_view(THREAD, 31, fixture_open(THREAD, NOW).view.unwrap().1);
        panel.comment("Looks good").unwrap();
        panel.acted(key, CommandOutcome::Accepted);
        assert_eq!(panel.follow_box("Looks good, but"), None);
    }

    /// Each pull request keeps its own comment while others show, and one
    /// sent does not come back, whenever GitHub answered.
    #[test]
    fn a_comment_follows_its_pull_request_until_it_is_sent() {
        let key = (THREAD, 31);
        let elsewhere = Some(ThreadId::new(2));
        let back = |panel: &mut PullRequestPanel| {
            panel.show(Some(THREAD));
            panel.open(31);
        };
        let mut panel = fixture_open(THREAD, NOW);
        panel.follow_box("");
        panel.show(elsewhere);
        assert_eq!(panel.follow_box("Half a thought").as_deref(), Some(""));
        back(&mut panel);
        assert_eq!(panel.follow_box("").as_deref(), Some("Half a thought"));

        // Answered after the box moved on.
        let mut panel = fixture_open(THREAD, NOW);
        panel.follow_box("");
        panel.comment("Looks good").unwrap();
        panel.show(elsewhere);
        panel.follow_box("Looks good");
        panel.acted(key, CommandOutcome::Accepted);
        back(&mut panel);
        assert_eq!(panel.follow_box("").as_deref(), Some(""));

        // Answered while another panel hid the box, still holding it.
        let mut panel = fixture_open(THREAD, NOW);
        panel.follow_box("");
        panel.comment("Looks good").unwrap();
        panel.show(elsewhere);
        panel.acted(key, CommandOutcome::Accepted);
        assert_eq!(panel.follow_box("Looks good").as_deref(), Some(""));
        back(&mut panel);
        assert_eq!(panel.follow_box("").as_deref(), Some(""));
    }

    #[test]
    fn closing_takes_the_comment_along() {
        let mut panel = fixture_open(THREAD, NOW);
        assert_eq!(
            panel.close("Replaced by #32.").unwrap().action,
            WirePullRequestAction::Close {
                body: "Replaced by #32.".into()
            }
        );
        assert_eq!(fixture_merged(THREAD, NOW).close(""), None);
    }

    #[test]
    fn a_labels_colour_becomes_the_nearest_tone() {
        // GitHub's own defaults: bug, enhancement, documentation, good
        // first issue, question, wontfix.
        assert_eq!(label_tone("d73a4a"), Some(Tone::Error));
        assert_eq!(label_tone("a2eeef"), Some(Tone::Accent));
        assert_eq!(label_tone("0075ca"), Some(Tone::Accent));
        assert_eq!(label_tone("7057ff"), Some(Tone::Merged));
        assert_eq!(label_tone("d876e3"), Some(Tone::Merged));
        assert_eq!(label_tone("ffffff"), None);
        assert_eq!(label_tone("fbca04"), Some(Tone::Warning));
        assert_eq!(label_tone("0e8a16"), Some(Tone::Success));
        assert_eq!(label_tone("zzzzzz"), None);
        assert_eq!(label_tone("1d76d"), None);
    }

    #[test]
    fn a_missing_pull_request_says_why() {
        let mut panel = fixture(THREAD, NOW);
        panel.open(12345);
        panel.set_view(
            THREAD,
            12345,
            WirePullRequestView {
                pull_request: None,
                read_at_ms: Some(NOW),
                problem: Some("acme/web has no pull request #12345.".into()),
            },
        );
        assert_eq!(
            panel.overview(NOW),
            [OverviewItem::Problem(
                "acme/web has no pull request #12345.".into()
            )]
        );
        assert_eq!(panel.open_title().as_deref(), Some("#12345"));
    }

    #[test]
    fn events_and_empty_reviews_read_plainly() {
        let panel = fixture_with(THREAD, NOW, |pull| {
            pull.state = WirePullRequestState::Merged;
            pull.merging = None;
            pull.mergeable = None;
            pull.checks = None;
            pull.check_runs.clear();
            pull.body = " ".into();
            pull.earlier_activity = true;
            for item in &mut pull.activity {
                if let WireActivity::Review { threads, .. } = item {
                    threads.truncate(1);
                    threads[0].resolved = true;
                }
            }
            pull.activity.remove(0);
            pull.activity.extend([
                WireActivity::ReviewRequested {
                    actor: Some("octocat".into()),
                    at_ms: None,
                    reviewer: Some("backend".into()),
                },
                WireActivity::Merged {
                    actor: Some("octocat".into()),
                    at_ms: None,
                    into: "main".into(),
                },
            ]);
        });
        let items = panel.overview(NOW);
        assert!(items.contains(&OverviewItem::Note(NO_DESCRIPTION_LABEL.into())));
        assert!(
            merge_lines(&panel).is_empty(),
            "merged, with no checks, there is nothing a merge waits for"
        );
        assert!(items.contains(&OverviewItem::Note("Older activity is on GitHub.".into())));
        let rows: Vec<ActivityRow> = items
            .into_iter()
            .filter_map(|item| match item {
                OverviewItem::Activity(row) => Some(row),
                _ => None,
            })
            .collect();
        let said: Vec<String> = rows
            .iter()
            .map(|row| format!("{} {}", row.actor, row.action))
            .collect();
        assert_eq!(
            said,
            [
                "you pushed 1 commit",
                "ana-r approved with 2 comments",
                "you requested a review from backend",
                "you merged it into main",
            ]
        );
        assert_eq!(rows[1].resolved.as_deref(), Some("1 thread resolved"));
        assert!(rows[1].threads.is_empty() && rows[1].body.is_none());
    }
}
