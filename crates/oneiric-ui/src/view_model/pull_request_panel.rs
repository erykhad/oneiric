//! The Pull requests panel (ADR 0022; the design canvas's Git & GitHub
//! boards 5 and 6): the selected thread's pull requests, its branch's open
//! one in its stack as a tree and its earlier ones under "Closed", and one
//! pull request opened from its row, as GitHub's own page shows it: its
//! state and branches, people and labels, description, checks and
//! activity.
//!
//! The daemon reads all of it through the user's `gh` while the panel
//! follows it ([`PullRequestPanel::follow`]) and works out the stack; this
//! model keeps what it sent and words it. What is open is this window's
//! own state.
//!
//! Actions (opening, merging, reviewing, replying, resolving) are later
//! slices: the header's "New" button, the overview's Merge box and the
//! activity's reply box have their places marked in the view and no data
//! yet.

use oneiric_protocol::ThreadId;
use oneiric_protocol::github::{WireChecks, WirePullRequestState, WireReviewDecision};
use oneiric_protocol::pull_requests::{
    WireActivity, WireCheck, WireCheckState, WirePullRequestList, WirePullRequestOverview,
    WirePullRequestSummary, WirePullRequestView, WireVerdict,
};

use super::{Tone, age};

/// The panel's title, and the status bar button's name.
pub const PULL_REQUESTS_LABEL: &str = "Pull requests";
/// Beside the title: whose they are.
pub const THIS_THREAD_LABEL: &str = "this thread";
/// The open pull request's back button.
pub const BACK_LABEL: &str = "Back to pull requests";
/// The header's refresh button.
pub const REFRESH_LABEL: &str = "Refresh";
/// The open pull request's link out.
pub const OPEN_ON_GITHUB_LABEL: &str = "Open on GitHub";
/// What the panel says with no thread selected.
pub const NO_THREAD_LABEL: &str = "Select a thread to see its pull requests";
/// What it says while the first read runs.
pub const LOADING_LABEL: &str = "Reading pull requests…";
/// What it says when the thread's branch is not on GitHub.
pub const NOT_ON_GITHUB_LABEL: &str = "This thread's branch is not on GitHub";
/// What it says when the branch has never had a pull request.
pub const NO_PULL_REQUESTS_LABEL: &str = "No pull requests for this thread's branch yet";
/// What the description says when there is none.
pub const NO_DESCRIPTION_LABEL: &str = "No description provided.";

/// One row of the list, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListRow {
    /// A section's title, what it says on the right, and how many it holds:
    /// "Stack · merges bottom-up · 3".
    Section {
        title: &'static str,
        note: Option<&'static str>,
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
    /// How far in the stack's tree it sits; 0 out of a stack.
    pub depth: u32,
    /// It is the thread's own: shown selected.
    pub own: bool,
    /// Its state's icon tone (open, draft, merged, closed).
    pub tone: Tone,
    /// The line under the title, its parts in their tones.
    pub meta: Vec<MetaPart>,
}

/// A part of a meta line: what it says, its icon and tone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaPart {
    pub text: String,
    pub icon: Option<MetaIcon>,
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

    fn toned(text: impl Into<String>, icon: Option<MetaIcon>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            icon,
            tone: Some(tone),
        }
    }
}

/// The small icons a meta line uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaIcon {
    Check,
    Cross,
    Pending,
    Comment,
}

/// What the list's body is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListBody {
    /// One line, as Zed's empty panels say it.
    Empty(String),
    Rows(Vec<ListRow>),
}

/// The open pull request's header: what the bar and the block under it
/// say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewHeader {
    pub title: String,
    /// "#31".
    pub number_label: String,
    /// "Open", "Draft", "Merged", "Closed", in its tone.
    pub state: (&'static str, Tone),
    /// "you opened 2h ago".
    pub opened: String,
    /// The author's initial, for the avatar.
    pub initial: String,
    pub additions: String,
    pub deletions: String,
    /// "eng-412 → main".
    pub branches: String,
    /// "main ← #29 ← #31 ← #34" when it sits in the thread's stack.
    pub stack: Option<String>,
    pub url: String,
}

/// One block of the open pull request, top to bottom, for a list whose
/// items may differ in height.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverviewItem {
    Header(OverviewHeader),
    /// A section's title, and what it says on the right.
    Section {
        title: &'static str,
        note: Option<String>,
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
    Check(CheckRow),
    /// A line of the merge box: an icon tone, what it says, its state.
    Merge {
        tone: Tone,
        text: String,
        state: String,
    },
    Activity(ActivityRow),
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
    /// A person, with their initial and their verdict's tone and word.
    Person {
        initial: String,
        verdict: Option<(Tone, &'static str)>,
    },
    /// A label, its dot in the theme's tone nearest its GitHub colour (as
    /// board 6 draws labels); `None` for a grey one.
    Label(Option<Tone>),
    /// Plain text, in a tone if any.
    Text(Option<Tone>),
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
    /// The actor's initial, for the avatar; `None` for an event's icon.
    pub initial: Option<String>,
    /// The actor ("you", a login).
    pub actor: String,
    /// What they did: "pushed 2 commits", "approved".
    pub action: String,
    pub tone: Option<Tone>,
    pub age: Option<String>,
    pub detail: ActivityDetail,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityDetail {
    None,
    /// Commits: each short id and headline.
    Commits(Vec<(String, String)>),
    /// A comment or a review's body.
    Markdown(String),
}

/// The panel: the thread shown, what the daemon sent of it, and what is
/// open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRequestPanel {
    thread_id: Option<ThreadId>,
    list: Option<WirePullRequestList>,
    open: Option<u64>,
    view: Option<(u64, WirePullRequestView)>,
    /// The signed-in GitHub login, to say "you".
    login: Option<String>,
}

impl PullRequestPanel {
    /// Show `thread_id`'s pull requests (or none): what was shown goes,
    /// the open one too. The same thread again keeps them.
    pub fn show(&mut self, thread_id: Option<ThreadId>) {
        if self.thread_id != thread_id {
            *self = Self {
                thread_id,
                login: self.login.take(),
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
        if self.thread_id == Some(thread_id) && self.open == Some(number) {
            self.view = Some((number, view));
        }
    }

    /// Open pull request `number`.
    pub fn open(&mut self, number: u64) {
        if self.open != Some(number) {
            self.open = Some(number);
            self.view = None;
        }
    }

    /// Back to the list.
    pub fn back(&mut self) {
        self.open = None;
        self.view = None;
    }

    pub fn opened(&self) -> Option<u64> {
        self.open
    }

    /// How many pull requests the list holds, for the header.
    pub fn count(&self) -> usize {
        self.list
            .as_ref()
            .map_or(0, |list| list.stack.len() + list.earlier.len())
    }

    /// The list's body as of `now`; `title_of` names another thread for
    /// "from “Redis client”".
    pub fn body(&self, now: u64, title_of: impl Fn(ThreadId) -> Option<String>) -> ListBody {
        if self.thread_id.is_none() {
            return ListBody::Empty(NO_THREAD_LABEL.to_owned());
        }
        let Some(list) = &self.list else {
            return ListBody::Empty(LOADING_LABEL.to_owned());
        };
        if list.branch.is_none() {
            return ListBody::Empty(NOT_ON_GITHUB_LABEL.to_owned());
        }
        if list.stack.is_empty() && list.earlier.is_empty() {
            return ListBody::Empty(match &list.problem {
                Some(problem) if list.read_at_ms.is_none() => problem.clone(),
                _ => NO_PULL_REQUESTS_LABEL.to_owned(),
            });
        }
        let mut rows = Vec::new();
        if let Some(problem) = &list.problem {
            rows.push(ListRow::Problem(problem.clone()));
        }
        if !list.stack.is_empty() {
            let stacked = list.stack.len() > 1;
            rows.push(ListRow::Section {
                title: if stacked { "Stack" } else { "Open" },
                note: stacked.then_some("merges bottom-up"),
                count: list.stack.len(),
            });
            for entry in &list.stack {
                let mut meta = Vec::new();
                let from = entry.thread_id.and_then(&title_of);
                match from {
                    Some(title) if !entry.own => {
                        meta.push(MetaPart::plain(format!("from “{title}”")));
                    }
                    _ => meta.push(MetaPart::plain(self.by(&entry.pull_request, now))),
                }
                meta.extend(status_parts(&entry.pull_request));
                rows.push(ListRow::Pull(PullRow {
                    number: entry.pull_request.number,
                    title: entry.pull_request.title.clone(),
                    number_label: format!("#{}", entry.pull_request.number),
                    depth: if stacked { entry.depth } else { 0 },
                    own: entry.own,
                    tone: state_tone(entry.pull_request.state),
                    meta,
                }));
            }
        }
        if !list.earlier.is_empty() {
            rows.push(ListRow::Section {
                title: "Closed",
                note: None,
                count: list.earlier.len(),
            });
            for pull in &list.earlier {
                let word = match pull.state {
                    WirePullRequestState::Merged => "merged",
                    _ => "closed",
                };
                let mut meta = vec![MetaPart::plain(word)];
                meta.push(MetaPart::plain(self.by(pull, now)));
                rows.push(ListRow::Pull(PullRow {
                    number: pull.number,
                    title: pull.title.clone(),
                    number_label: format!("#{}", pull.number),
                    depth: 0,
                    own: false,
                    tone: state_tone(pull.state),
                    meta,
                }));
            }
        }
        ListBody::Rows(rows)
    }

    /// "you · 2h", "ana-r · 3d".
    fn by(&self, pull: &WirePullRequestSummary, now: u64) -> String {
        let who = self.who(pull.author.as_deref());
        match pull.created_at_ms {
            Some(at) => format!("{who} · {}", age(at, now)),
            None => who,
        }
    }

    fn who(&self, login: Option<&str>) -> String {
        match login {
            Some(login) if Some(login) == self.login.as_deref() => "you".to_owned(),
            Some(login) => login.to_owned(),
            None => "ghost".to_owned(),
        }
    }

    /// The open pull request's summary from the list, for its bar while
    /// it is read.
    fn summary(&self, number: u64) -> Option<&WirePullRequestSummary> {
        let list = self.list.as_ref()?;
        list.stack
            .iter()
            .map(|entry| &entry.pull_request)
            .chain(&list.earlier)
            .find(|pull| pull.number == number)
    }

    /// The open pull request's bar title: its title, from the list until
    /// it is read.
    pub fn open_title(&self) -> Option<String> {
        let number = self.open?;
        let read = self
            .view
            .as_ref()
            .and_then(|(_, view)| view.pull_request.as_ref())
            .map(|pull| pull.title.clone());
        Some(
            read.or_else(|| self.summary(number).map(|pull| pull.title.clone()))
                .unwrap_or_else(|| format!("#{number}")),
        )
    }

    /// The open pull request's link, once known.
    pub fn open_url(&self) -> Option<String> {
        let number = self.open?;
        self.view
            .as_ref()
            .and_then(|(_, view)| view.pull_request.as_ref())
            .map(|pull| pull.url.clone())
            .or_else(|| self.summary(number).map(|pull| pull.url.clone()))
    }

    /// The open pull request's blocks as of `now`; empty while it is read.
    pub fn overview(&self, now: u64) -> Vec<OverviewItem> {
        let Some((_, view)) = &self.view else {
            return Vec::new();
        };
        let Some(pull) = &view.pull_request else {
            return view
                .problem
                .clone()
                .map(OverviewItem::Problem)
                .into_iter()
                .collect();
        };
        let mut items = Vec::new();
        if let Some(problem) = &view.problem {
            items.push(OverviewItem::Problem(problem.clone()));
        }
        items.push(OverviewItem::Header(self.header(pull, now)));
        items.push(OverviewItem::Section {
            title: "Details",
            note: None,
        });
        items.extend(self.details(pull));
        items.push(OverviewItem::Section {
            title: "Description",
            note: None,
        });
        items.push(if pull.body.trim().is_empty() {
            OverviewItem::Note(NO_DESCRIPTION_LABEL.to_owned())
        } else {
            OverviewItem::Markdown {
                key: format!("pr-{}-body", pull.number),
                text: pull.body.clone(),
            }
        });
        items.extend(merge_box(pull));
        items.push(OverviewItem::Section {
            title: "Activity",
            note: None,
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
        items
    }

    fn header(&self, pull: &WirePullRequestOverview, now: u64) -> OverviewHeader {
        let who = self.who(pull.author.as_deref());
        let opened = match pull.created_at_ms {
            Some(at) => format!("{who} opened {} ago", age(at, now)),
            None => format!("{who} opened it"),
        };
        OverviewHeader {
            title: pull.title.clone(),
            number_label: format!("#{}", pull.number),
            state: state_word(pull.state),
            opened,
            initial: initial(pull.author.as_deref()),
            additions: format!("+{}", pull.additions),
            deletions: format!("−{}", pull.deletions),
            branches: format!("{} → {}", pull.head_branch, pull.base_branch),
            stack: self.stack_line(pull.number),
            url: pull.url.clone(),
        }
    }

    /// "main ← #29 ← #31 ← #34": the open pull request's line through
    /// the thread's stack, from the default branch to its last child.
    fn stack_line(&self, number: u64) -> Option<String> {
        let list = self.list.as_ref()?;
        if list.stack.len() < 2 {
            return None;
        }
        let at = list
            .stack
            .iter()
            .position(|entry| entry.pull_request.number == number)?;
        // Up: each shallower one before it.
        let mut path = vec![&list.stack[at]];
        let mut depth = list.stack[at].depth;
        for entry in list.stack[..at].iter().rev() {
            if entry.depth < depth {
                path.insert(0, entry);
                depth = entry.depth;
            }
        }
        // Down: the first child at each level.
        let mut depth = list.stack[at].depth;
        for entry in &list.stack[at + 1..] {
            if entry.depth == depth + 1 {
                path.push(entry);
                depth += 1;
            } else if entry.depth <= list.stack[at].depth {
                break;
            }
        }
        let base = path.first()?.pull_request.base_branch.clone();
        let mut line = base;
        for entry in path {
            line.push_str(&format!(" ← #{}", entry.pull_request.number));
        }
        Some(line)
    }

    fn details(&self, pull: &WirePullRequestOverview) -> Vec<OverviewItem> {
        let person = |name: &str, verdict: Option<(Tone, &'static str)>| Chip {
            text: self.who(Some(name)),
            kind: ChipKind::Person {
                initial: initial(Some(name)),
                verdict,
            },
        };
        let none = || {
            vec![Chip {
                text: "None".to_owned(),
                kind: ChipKind::Text(None),
            }]
        };
        let reviewers: Vec<Chip> = pull
            .reviewers
            .iter()
            .map(|reviewer| person(&reviewer.name, Some(verdict_word(reviewer.verdict))))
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
                    kind: ChipKind::Text(None),
                }],
            });
        }
        if !pull.closing_issues.is_empty() {
            let mut values: Vec<Chip> = pull
                .closing_issues
                .iter()
                .map(|issue| Chip {
                    text: format!("#{} {}", issue.number, issue.title),
                    kind: ChipKind::Text(Some(Tone::Accent)),
                })
                .collect();
            values.push(Chip {
                text: "closes on merge".to_owned(),
                kind: ChipKind::Text(None),
            });
            items.push(OverviewItem::Detail {
                label: "Issues",
                values,
            });
        }
        items
    }

    /// The timeline as rows, a run of commits by one author as one.
    fn activity(&self, pull: &WirePullRequestOverview, now: u64) -> Vec<ActivityRow> {
        let mut rows: Vec<ActivityRow> = Vec::new();
        for (index, item) in pull.activity.iter().enumerate() {
            let key = format!("pr-{}-activity-{index}", pull.number);
            let ago = |at: &Option<u64>| at.map(|at| age(at, now));
            let row = match item {
                WireActivity::Commit {
                    author,
                    at_ms,
                    short_oid,
                    headline,
                    ..
                } => {
                    let actor = self.who(author.as_deref());
                    if let Some(last) = rows.last_mut()
                        && let ActivityDetail::Commits(commits) = &mut last.detail
                        && last.actor == actor
                    {
                        commits.push((short_oid.clone(), headline.clone()));
                        last.action = pushed(commits.len());
                        last.age = ago(at_ms);
                        continue;
                    }
                    ActivityRow {
                        key,
                        initial: Some(initial(author.as_deref())),
                        actor,
                        action: pushed(1),
                        tone: None,
                        age: ago(at_ms),
                        detail: ActivityDetail::Commits(vec![(
                            short_oid.clone(),
                            headline.clone(),
                        )]),
                        url: None,
                    }
                }
                WireActivity::Comment {
                    author,
                    at_ms,
                    body,
                    url,
                } => ActivityRow {
                    key,
                    initial: Some(initial(author.as_deref())),
                    actor: self.who(author.as_deref()),
                    action: "commented".to_owned(),
                    tone: None,
                    age: ago(at_ms),
                    detail: markdown(body),
                    url: Some(url.clone()),
                },
                WireActivity::Review {
                    author,
                    at_ms,
                    verdict,
                    body,
                    comments,
                    url,
                } => {
                    let (tone, word) = match verdict {
                        WireVerdict::Approved => (Some(Tone::Success), "approved"),
                        WireVerdict::ChangesRequested => (Some(Tone::Warning), "requested changes"),
                        WireVerdict::Dismissed => (None, "had a review dismissed"),
                        WireVerdict::Commented | WireVerdict::Requested => (None, "reviewed"),
                    };
                    let action = match comments {
                        0 => word.to_owned(),
                        1 => format!("{word} with 1 comment"),
                        n => format!("{word} with {n} comments"),
                    };
                    ActivityRow {
                        key,
                        initial: Some(initial(author.as_deref())),
                        actor: self.who(author.as_deref()),
                        action,
                        tone,
                        age: ago(at_ms),
                        detail: markdown(body),
                        url: Some(url.clone()),
                    }
                }
                WireActivity::ReviewRequested {
                    actor,
                    at_ms,
                    reviewer,
                } => ActivityRow {
                    key,
                    initial: Some(initial(actor.as_deref())),
                    actor: self.who(actor.as_deref()),
                    action: match reviewer {
                        Some(reviewer) => {
                            format!("requested a review from {}", self.who(Some(reviewer)))
                        }
                        None => "requested a review".to_owned(),
                    },
                    tone: None,
                    age: ago(at_ms),
                    detail: ActivityDetail::None,
                    url: None,
                },
                WireActivity::ReadyForReview { actor, at_ms } => event(
                    key,
                    self.who(actor.as_deref()),
                    "marked it ready for review",
                    None,
                    ago(at_ms),
                ),
                WireActivity::Merged { actor, at_ms, into } => event(
                    key,
                    self.who(actor.as_deref()),
                    &format!("merged it into {into}"),
                    Some(Tone::Merged),
                    ago(at_ms),
                ),
                WireActivity::Closed { actor, at_ms } => event(
                    key,
                    self.who(actor.as_deref()),
                    "closed it",
                    Some(Tone::Error),
                    ago(at_ms),
                ),
                WireActivity::Reopened { actor, at_ms } => event(
                    key,
                    self.who(actor.as_deref()),
                    "reopened it",
                    Some(Tone::Success),
                    ago(at_ms),
                ),
            };
            rows.push(row);
        }
        rows
    }
}

fn pushed(count: usize) -> String {
    match count {
        1 => "pushed 1 commit".to_owned(),
        n => format!("pushed {n} commits"),
    }
}

fn markdown(body: &str) -> ActivityDetail {
    if body.trim().is_empty() {
        ActivityDetail::None
    } else {
        ActivityDetail::Markdown(body.to_owned())
    }
}

fn event(
    key: String,
    actor: String,
    action: &str,
    tone: Option<Tone>,
    age: Option<String>,
) -> ActivityRow {
    ActivityRow {
        key,
        initial: None,
        actor,
        action: action.to_owned(),
        tone,
        age,
        detail: ActivityDetail::None,
        url: None,
    }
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

/// A pull request's state, for its icon.
pub fn state_tone(state: WirePullRequestState) -> Tone {
    match state {
        WirePullRequestState::Open => Tone::Success,
        WirePullRequestState::Draft => Tone::Info,
        WirePullRequestState::Merged => Tone::Merged,
        WirePullRequestState::Closed => Tone::Error,
    }
}

fn state_word(state: WirePullRequestState) -> (&'static str, Tone) {
    let word = match state {
        WirePullRequestState::Open => "Open",
        WirePullRequestState::Draft => "Draft",
        WirePullRequestState::Merged => "Merged",
        WirePullRequestState::Closed => "Closed",
    };
    (word, state_tone(state))
}

fn verdict_word(verdict: WireVerdict) -> (Tone, &'static str) {
    match verdict {
        WireVerdict::Approved => (Tone::Success, "approved"),
        WireVerdict::ChangesRequested => (Tone::Warning, "changes requested"),
        WireVerdict::Requested => (Tone::Info, "pending"),
        WireVerdict::Commented => (Tone::Info, "commented"),
        WireVerdict::Dismissed => (Tone::Info, "dismissed"),
    }
}

/// What a row says of its reviews, checks and comments, after who and
/// when: "draft", "approved", "1 failing", "2" (comments).
fn status_parts(pull: &WirePullRequestSummary) -> Vec<MetaPart> {
    let mut parts = Vec::new();
    if pull.state == WirePullRequestState::Draft {
        parts.push(MetaPart::plain("draft"));
    }
    match pull.review {
        Some(WireReviewDecision::Approved) => {
            parts.push(MetaPart::toned(
                "approved",
                Some(MetaIcon::Check),
                Tone::Success,
            ));
        }
        Some(WireReviewDecision::ChangesRequested) => {
            parts.push(MetaPart::toned("changes requested", None, Tone::Warning))
        }
        Some(WireReviewDecision::ReviewRequired) | None => {}
    }
    match pull.checks {
        Some(WireChecks::Passing) => {
            parts.push(MetaPart::toned(
                "checks",
                Some(MetaIcon::Check),
                Tone::Success,
            ));
        }
        Some(WireChecks::Failing) => parts.push(MetaPart::toned(
            if pull.failing_checks > 0 {
                format!("{} failing", pull.failing_checks)
            } else {
                "checks failing".to_owned()
            },
            Some(MetaIcon::Cross),
            Tone::Error,
        )),
        Some(WireChecks::Pending) => {
            parts.push(MetaPart::toned(
                "running",
                Some(MetaIcon::Pending),
                Tone::Accent,
            ));
        }
        None => {}
    }
    if pull.comments > 0 {
        parts.push(MetaPart {
            text: pull.comments.to_string(),
            icon: Some(MetaIcon::Comment),
            tone: None,
        });
    }
    parts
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

/// The Merge box: how the checks, the reviews and a clean merge stand,
/// then each check with its link. The buttons that merge are a later
/// slice's.
fn merge_box(pull: &WirePullRequestOverview) -> Vec<OverviewItem> {
    let runs = &pull.check_runs;
    let failed = runs
        .iter()
        .filter(|check| check.state == WireCheckState::Failed)
        .count();
    let running = runs
        .iter()
        .filter(|check| check.state == WireCheckState::Pending)
        .count();
    let note = match runs.len() {
        0 => None,
        1 => Some("1 check".to_owned()),
        n => Some(format!("{n} checks")),
    };
    let mut items = vec![OverviewItem::Section {
        title: "Merge",
        note,
    }];
    if !runs.is_empty() || pull.checks.is_some() {
        let (tone, text, state) = if failed > 0 {
            (
                Tone::Error,
                format!(
                    "{} failing",
                    if failed == 1 {
                        "1 check".to_owned()
                    } else {
                        format!("{failed} checks")
                    }
                ),
                "failing".to_owned(),
            )
        } else if running > 0 || pull.checks == Some(WireChecks::Pending) {
            (
                Tone::Accent,
                format!("{running} running"),
                "waiting".to_owned(),
            )
        } else {
            (
                Tone::Success,
                format!("{} checks passed", runs.len()),
                "passed".to_owned(),
            )
        };
        items.push(OverviewItem::Merge { tone, text, state });
    }
    match pull.review {
        Some(WireReviewDecision::Approved) => items.push(OverviewItem::Merge {
            tone: Tone::Success,
            text: "Approved".to_owned(),
            state: "approved".to_owned(),
        }),
        Some(WireReviewDecision::ChangesRequested) => items.push(OverviewItem::Merge {
            tone: Tone::Warning,
            text: "Changes requested".to_owned(),
            state: "blocked".to_owned(),
        }),
        Some(WireReviewDecision::ReviewRequired) => items.push(OverviewItem::Merge {
            tone: Tone::Warning,
            text: "Review required".to_owned(),
            state: "waiting".to_owned(),
        }),
        None => {}
    }
    match pull.mergeable {
        Some(true) => items.push(OverviewItem::Merge {
            tone: Tone::Success,
            text: format!("No conflicts with {}", pull.base_branch),
            state: "clean".to_owned(),
        }),
        Some(false) => items.push(OverviewItem::Merge {
            tone: Tone::Error,
            text: format!("Conflicts with {}", pull.base_branch),
            state: "conflicts".to_owned(),
        }),
        None => {}
    }
    items.extend(
        runs.iter()
            .map(|check| OverviewItem::Check(check_row(check))),
    );
    // Merged or closed with no checks: nothing to say.
    if items.len() == 1 {
        items.clear();
    }
    items
}

/// Thread `thread`'s panel with a stack of three (the lowest from thread
/// `base`) and a closed one, signed in as `octocat`, for the gallery and
/// tests.
pub fn fixture(thread: ThreadId, base_thread: ThreadId, now: u64) -> PullRequestPanel {
    use oneiric_protocol::pull_requests::{WireGithubBranch, WireStackedPullRequest};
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
    let mut base = pull(
        29,
        "Add Redis client and health check",
        WirePullRequestState::Open,
        "ana-r",
        "main",
        "eng-410-redis-client",
    );
    base.review = Some(WireReviewDecision::Approved);
    base.checks = Some(WireChecks::Passing);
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
    let stacked = |depth, own, thread_id, pull_request| WireStackedPullRequest {
        depth,
        own,
        thread_id,
        pull_request,
    };
    let mut panel = PullRequestPanel::default();
    panel.set_login(Some("octocat".into()));
    panel.show(Some(thread));
    panel.set_list(
        thread,
        WirePullRequestList {
            branch: Some(WireGithubBranch {
                owner: "acme".into(),
                name: "web".into(),
                branch: "eng-412-rate-limit".into(),
            }),
            stack: vec![
                stacked(0, false, Some(base_thread), base),
                stacked(1, true, None, ours),
                stacked(2, false, None, above),
            ],
            earlier: vec![closed],
            read_at_ms: Some(now),
            problem: None,
        },
    );
    panel
}

/// The fixture panel with #31 open and read, as board 6 draws it.
pub fn fixture_open(thread: ThreadId, base: ThreadId, now: u64) -> PullRequestPanel {
    use oneiric_protocol::pull_requests::{WireLabel, WireReviewer};
    let minute = 60_000;
    let mut panel = fixture(thread, base, now);
    panel.open(31);
    let check = |name: &str, state, url: &str| WireCheck {
        name: name.into(),
        group: Some("ci".into()),
        state,
        url: Some(url.into()),
    };
    panel.set_view(
        thread,
        31,
        WirePullRequestView {
            pull_request: Some(WirePullRequestOverview {
                number: 31,
                title: "Rate-limit /api/export".into(),
                url: "https://github.com/acme/web/pull/31".into(),
                state: WirePullRequestState::Open,
                author: Some("octocat".into()),
                created_at_ms: Some(now - 120 * minute),
                additions: 137,
                deletions: 2,
                changed_files: 5,
                commits: 2,
                base_branch: "eng-410-redis-client".into(),
                head_branch: "eng-412-rate-limit".into(),
                mergeable: Some(true),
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
                        color: "e99695".into(),
                    },
                ],
                milestone: Some("Q1 hardening".into()),
                closing_issues: Vec::new(),
                body: "## Summary\n\n- Redis-backed limiter, 10 requests per minute per org\n- 429 with `Retry-After` in seconds\n- Builds on the Redis client from #29\n\n## Testing\n\n`pnpm vitest rateLimit` · 6 passed".into(),
                checks: Some(WireChecks::Failing),
                check_runs: vec![
                    check("lint", WireCheckState::Failed, "https://github.com/acme/web/actions/runs/1"),
                    check("test", WireCheckState::Passed, "https://github.com/acme/web/actions/runs/2"),
                    check("build", WireCheckState::Passed, "https://github.com/acme/web/actions/runs/3"),
                ],
                activity: vec![
                    WireActivity::Commit {
                        author: Some("octocat".into()),
                        at_ms: Some(now - 120 * minute),
                        oid: "c19e0a4".into(),
                        short_oid: "c19e0a4".into(),
                        headline: "Add Redis-backed rate limiter".into(),
                    },
                    WireActivity::Commit {
                        author: Some("octocat".into()),
                        at_ms: Some(now - 118 * minute),
                        oid: "8d2b771".into(),
                        short_oid: "8d2b771".into(),
                        headline: "Wire limiter into /api/export".into(),
                    },
                    WireActivity::Review {
                        author: Some("ana-r".into()),
                        at_ms: Some(now - 12 * minute),
                        verdict: WireVerdict::Approved,
                        body: "Should the window come from config? Reports will want a different one.".into(),
                        comments: 2,
                        url: "https://github.com/acme/web/pull/31#pullrequestreview-1".into(),
                    },
                ],
                earlier_activity: false,
            }),
            read_at_ms: Some(now),
            problem: None,
        },
    );
    panel
}

/// The fixture panel with #31 open, merged: no checks, a short
/// description, its activity in view, for the gallery.
pub fn fixture_merged(thread: ThreadId, base: ThreadId, now: u64) -> PullRequestPanel {
    let minute = 60_000;
    let mut panel = fixture_open(thread, base, now);
    if let Some((number, mut view)) = panel.view.clone()
        && let Some(pull) = view.pull_request.as_mut()
    {
        pull.state = WirePullRequestState::Merged;
        pull.mergeable = None;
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
        panel.set_view(thread, number, view);
    }
    panel
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn titles(id: ThreadId) -> Option<String> {
        (id == ThreadId::new(2)).then(|| "Redis client".to_owned())
    }

    fn pulls(body: ListBody) -> Vec<PullRow> {
        match body {
            ListBody::Rows(rows) => rows
                .into_iter()
                .filter_map(|row| match row {
                    ListRow::Pull(pull) => Some(pull),
                    _ => None,
                })
                .collect(),
            ListBody::Empty(text) => panic!("expected rows, got {text}"),
        }
    }

    #[test]
    fn the_stack_is_a_tree_with_the_threads_own_selected_and_closed_ones_after() {
        let panel = fixture(ThreadId::new(1), ThreadId::new(2), NOW);
        let body = panel.body(NOW, titles);
        let ListBody::Rows(rows) = &body else {
            panic!("expected rows");
        };
        assert_eq!(
            rows[0],
            ListRow::Section {
                title: "Stack",
                note: Some("merges bottom-up"),
                count: 3
            }
        );
        let pulls = pulls(body.clone());
        let tree: Vec<(u64, u32, bool)> = pulls
            .iter()
            .map(|pull| (pull.number, pull.depth, pull.own))
            .collect();
        assert_eq!(
            tree,
            [
                (29, 0, false),
                (31, 1, true),
                (34, 2, false),
                (27, 0, false)
            ]
        );
        let words = |pull: &PullRow| -> Vec<String> {
            pull.meta.iter().map(|part| part.text.clone()).collect()
        };
        assert_eq!(
            words(&pulls[0]),
            ["from “Redis client”", "approved", "checks"]
        );
        assert_eq!(words(&pulls[1]), ["you · 2h", "approved", "1 failing", "2"]);
        assert_eq!(pulls[1].meta[2].tone, Some(Tone::Error));
        assert_eq!(words(&pulls[2]), ["claude-bot · 20m", "draft", "running"]);
        assert_eq!(words(&pulls[3]), ["closed", "you · 2d"]);
        assert!(rows.contains(&ListRow::Section {
            title: "Closed",
            note: None,
            count: 1
        }));
        assert_eq!(panel.count(), 4);
    }

    #[test]
    fn a_lone_open_pull_request_is_listed_as_open_not_as_a_stack() {
        let mut panel = fixture(ThreadId::new(1), ThreadId::new(2), NOW);
        let thread = ThreadId::new(1);
        let mut list = panel.list.clone().unwrap();
        list.stack.retain(|entry| entry.own);
        list.stack[0].depth = 1;
        panel.set_list(thread, list);
        let body = panel.body(NOW, titles);
        let ListBody::Rows(rows) = &body else {
            panic!("expected rows");
        };
        assert_eq!(
            rows[0],
            ListRow::Section {
                title: "Open",
                note: None,
                count: 1
            }
        );
        assert_eq!(pulls(body)[0].depth, 0);
    }

    #[test]
    fn the_list_says_why_it_is_empty() {
        let mut panel = PullRequestPanel::default();
        assert_eq!(
            panel.body(NOW, titles),
            ListBody::Empty(NO_THREAD_LABEL.into())
        );
        let thread = ThreadId::new(1);
        panel.show(Some(thread));
        assert_eq!(
            panel.body(NOW, titles),
            ListBody::Empty(LOADING_LABEL.into())
        );
        let mut list = fixture(ThreadId::new(1), ThreadId::new(2), NOW)
            .list
            .unwrap();
        list.branch = None;
        list.stack.clear();
        list.earlier.clear();
        panel.set_list(thread, list.clone());
        assert_eq!(
            panel.body(NOW, titles),
            ListBody::Empty(NOT_ON_GITHUB_LABEL.into())
        );
        list.branch = fixture(ThreadId::new(1), ThreadId::new(2), NOW)
            .list
            .unwrap()
            .branch;
        panel.set_list(thread, list.clone());
        assert_eq!(
            panel.body(NOW, titles),
            ListBody::Empty(NO_PULL_REQUESTS_LABEL.into())
        );
        list.read_at_ms = None;
        list.problem = Some("gh is not signed in".into());
        panel.set_list(thread, list);
        assert_eq!(
            panel.body(NOW, titles),
            ListBody::Empty("gh is not signed in".into())
        );
    }

    #[test]
    fn a_failed_read_says_so_over_what_was_read() {
        let mut panel = fixture(ThreadId::new(1), ThreadId::new(2), NOW);
        let mut list = panel.list.clone().unwrap();
        list.problem = Some("error connecting to api.github.com".into());
        panel.set_list(ThreadId::new(1), list);
        let ListBody::Rows(rows) = panel.body(NOW, titles) else {
            panic!("expected rows");
        };
        assert_eq!(
            rows[0],
            ListRow::Problem("error connecting to api.github.com".into())
        );
    }

    #[test]
    fn opening_one_follows_it_and_another_thread_closes_it() {
        let mut panel = fixture(ThreadId::new(1), ThreadId::new(2), NOW);
        assert_eq!(panel.follow(), (Some(ThreadId::new(1)), None));
        panel.open(31);
        assert_eq!(panel.follow(), (Some(ThreadId::new(1)), Some(31)));
        assert_eq!(
            panel.open_title().as_deref(),
            Some("Rate-limit /api/export")
        );
        assert!(panel.overview(NOW).is_empty(), "nothing until it is read");
        // What another pull request's read brings is not shown.
        let open = fixture_open(ThreadId::new(1), ThreadId::new(2), NOW);
        let view = open.view.unwrap().1;
        panel.set_view(ThreadId::new(1), 34, view.clone());
        assert!(panel.overview(NOW).is_empty());
        panel.set_view(ThreadId::new(1), 31, view);
        assert!(!panel.overview(NOW).is_empty());
        panel.back();
        assert_eq!(panel.follow(), (Some(ThreadId::new(1)), None));
        panel.open(31);
        panel.show(Some(ThreadId::new(2)));
        assert_eq!(panel.follow(), (Some(ThreadId::new(2)), None));
        assert_eq!(
            panel.body(NOW, titles),
            ListBody::Empty(LOADING_LABEL.into())
        );
        panel.show(None);
        assert_eq!(panel.follow(), (None, None));
    }

    #[test]
    fn the_overview_reads_as_githubs_page() {
        let panel = fixture_open(ThreadId::new(1), ThreadId::new(2), NOW);
        let items = panel.overview(NOW);
        let OverviewItem::Header(header) = &items[0] else {
            panic!("expected the header first, got {:?}", items[0]);
        };
        assert_eq!(header.state, ("Open", Tone::Success));
        assert_eq!(header.opened, "you opened 2h ago");
        assert_eq!(header.initial, "O");
        assert_eq!(
            (header.additions.as_str(), header.deletions.as_str()),
            ("+137", "−2")
        );
        assert_eq!(header.branches, "eng-412-rate-limit → eng-410-redis-client");
        assert_eq!(header.stack.as_deref(), Some("main ← #29 ← #31 ← #34"));
        let reviewers = items.iter().find_map(|item| match item {
            OverviewItem::Detail {
                label: "Reviewers",
                values,
            } => Some(values.clone()),
            _ => None,
        });
        let reviewers = reviewers.unwrap();
        assert_eq!(reviewers[0].text, "ana-r");
        assert!(matches!(
            &reviewers[1].kind,
            ChipKind::Person {
                verdict: Some((Tone::Info, "pending")),
                ..
            }
        ));
        let assignees = items.iter().find_map(|item| match item {
            OverviewItem::Detail {
                label: "Assignees",
                values,
            } => Some(values[0].text.clone()),
            _ => None,
        });
        assert_eq!(assignees.as_deref(), Some("you"));
        assert!(items.iter().any(|item| matches!(
            item,
            OverviewItem::Markdown { text, .. } if text.starts_with("## Summary")
        )));
        assert!(items.contains(&OverviewItem::Merge {
            tone: Tone::Error,
            text: "1 check failing".into(),
            state: "failing".into()
        }));
        assert!(items.contains(&OverviewItem::Merge {
            tone: Tone::Success,
            text: "No conflicts with eng-410-redis-client".into(),
            state: "clean".into()
        }));
        let checks: Vec<(&str, &'static str, bool)> = items
            .iter()
            .filter_map(|item| match item {
                OverviewItem::Check(check) => {
                    Some((check.name.as_str(), check.state, check.url.is_some()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            checks,
            [
                ("lint", "failed", true),
                ("test", "passed", true),
                ("build", "passed", true)
            ]
        );
        let activity: Vec<(String, String, Option<String>)> = items
            .iter()
            .filter_map(|item| match item {
                OverviewItem::Activity(row) => {
                    Some((row.actor.clone(), row.action.clone(), row.age.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            activity,
            [
                ("you".into(), "pushed 2 commits".into(), Some("1h".into())),
                (
                    "ana-r".into(),
                    "approved with 2 comments".into(),
                    Some("12m".into())
                ),
            ]
        );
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
        let mut panel = fixture(ThreadId::new(1), ThreadId::new(2), NOW);
        panel.open(12345);
        panel.set_view(
            ThreadId::new(1),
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
        let mut panel = fixture_open(ThreadId::new(1), ThreadId::new(2), NOW);
        let (number, mut view) = panel.view.clone().unwrap();
        let pull = view.pull_request.as_mut().unwrap();
        pull.state = WirePullRequestState::Merged;
        pull.mergeable = None;
        pull.review = None;
        pull.checks = None;
        pull.check_runs.clear();
        pull.body = " ".into();
        pull.earlier_activity = true;
        pull.activity = vec![
            WireActivity::ReviewRequested {
                actor: Some("octocat".into()),
                at_ms: None,
                reviewer: Some("backend".into()),
            },
            WireActivity::Review {
                author: Some("mo-k".into()),
                at_ms: None,
                verdict: WireVerdict::ChangesRequested,
                body: String::new(),
                comments: 1,
                url: "u".into(),
            },
            WireActivity::Merged {
                actor: Some("octocat".into()),
                at_ms: None,
                into: "main".into(),
            },
        ];
        panel.set_view(ThreadId::new(1), number, view);
        let items = panel.overview(NOW);
        assert!(items.contains(&OverviewItem::Note(NO_DESCRIPTION_LABEL.into())));
        assert!(
            !items
                .iter()
                .any(|item| matches!(item, OverviewItem::Section { title: "Merge", .. })),
            "merged, with no checks and no review, the Merge box says nothing"
        );
        assert!(items.contains(&OverviewItem::Note("Older activity is on GitHub.".into())));
        let rows: Vec<(String, ActivityDetail)> = items
            .into_iter()
            .filter_map(|item| match item {
                OverviewItem::Activity(row) => {
                    Some((format!("{} {}", row.actor, row.action), row.detail))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "you requested a review from backend".into(),
                    ActivityDetail::None
                ),
                (
                    "mo-k requested changes with 1 comment".into(),
                    ActivityDetail::None
                ),
                ("you merged it into main".into(), ActivityDetail::None),
            ]
        );
    }
}
