//! The open pull requests and issues of the project one connection
//! follows (`watch_open_items`, ADR 0032), read through the user's `gh`
//! for that connection alone.
//!
//! The follower reads the newest [`PAGE`] of each kind in one query, at
//! once, every [`GithubServices::interval`] after and when the client
//! refreshes or has acted on a pull request; and the next page of one kind
//! each time the client asks for more. GitHub's cursors stay here. A
//! refresh reads again as many as are listed, but at most one query's
//! worth ([`oneiric_github::MAX_PAGE`] of each): older ones stay as they
//! were read, so scrolling far back never makes every refresh costlier. A
//! failed read keeps what was read before, with the reason. Dropping the
//! follower stops its task; what it read stays with the connection
//! ([`Kept`]), so one that goes back to a project goes on from there.
//!
//! Like the threads' pull requests (ADR 0020) these are observed, not
//! recorded: no event, no table.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use oneiric_core::ProjectId;
use oneiric_engine::EngineHandle;
use oneiric_github::{MAX_PAGE, OpenIssue, Page, PageOf, PullSummary, Repo};
use oneiric_protocol::ServerMessage;
use oneiric_protocol::open_items::{WireMoreItems, WireOpenIssue, WireOpenItemKind, WireOpenItems};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::github::{GithubFeed, GithubServices, origin_on_github};
use crate::pull_requests::{repository, summary};

/// How many of a kind one page holds: a few more than the list shows
/// without scrolling.
const PAGE: usize = 10;

/// The open items a connection follows, read in a task of their own that
/// ends when this is dropped.
pub(crate) struct Following {
    project_id: ProjectId,
    asked: Arc<Asked>,
    task: JoinHandle<()>,
}

/// What the connection asks of its follower's task.
#[derive(Default)]
struct Asked {
    wake: Notify,
    refresh: AtomicBool,
    more_pulls: AtomicBool,
    more_issues: AtomicBool,
}

impl Drop for Following {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Following {
    /// Read what is listed again now.
    pub(crate) fn refresh(&self) {
        self.asked.refresh.store(true, Ordering::SeqCst);
        self.asked.wake.notify_one();
    }

    /// Read the next page of `kind`, if `project_id` is still followed.
    pub(crate) fn more(&self, project_id: ProjectId, kind: WireOpenItemKind) {
        if project_id != self.project_id {
            return;
        }
        let more = match kind {
            WireOpenItemKind::PullRequest => &self.asked.more_pulls,
            WireOpenItemKind::Issue => &self.asked.more_issues,
        };
        more.store(true, Ordering::SeqCst);
        self.asked.wake.notify_one();
    }

    /// Whether `message`, which a follower sent, is about the project
    /// followed now: one read before a change may still arrive after it.
    pub(crate) fn current(&self, message: &ServerMessage) -> bool {
        matches!(message, ServerMessage::OpenItems { project_id, .. }
            if project_id.get() == self.project_id.get())
    }
}

/// What a connection's followers have read, by project.
#[derive(Debug, Clone, Default)]
pub(crate) struct Kept(Arc<Mutex<HashMap<ProjectId, Listed>>>);

impl Kept {
    /// What was read of `project_id`, to go on from.
    fn of(&self, project_id: ProjectId) -> Listed {
        let kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut listed = kept.get(&project_id).cloned().unwrap_or_default();
        // A page being read when its follower stopped never came.
        (listed.pulls.loading, listed.issues.loading) = (false, false);
        listed.anew = true;
        listed
    }

    fn keep(&self, project_id: ProjectId, listed: &Listed) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.insert(project_id, listed.clone());
    }
}

/// Start following `project_id`'s open items, from what `kept` has of
/// them; what is read goes to `out`.
pub(crate) fn follow(
    feed: &GithubFeed,
    engine: EngineHandle,
    project_id: ProjectId,
    kept: Kept,
    out: mpsc::UnboundedSender<ServerMessage>,
) -> Following {
    let asked = Arc::new(Asked::default());
    let task = tokio::spawn(run(
        feed.services().clone(),
        engine,
        project_id,
        kept,
        Arc::clone(&asked),
        out,
    ));
    Following {
        project_id,
        asked,
        task,
    }
}

async fn run(
    services: GithubServices,
    engine: EngineHandle,
    project_id: ProjectId,
    kept: Kept,
    asked: Arc<Asked>,
    out: mpsc::UnboundedSender<ServerMessage>,
) {
    let mut listed = kept.of(project_id);
    let send = |listed: &Listed| {
        kept.keep(project_id, listed);
        out.send(ServerMessage::OpenItems {
            project_id: oneiric_protocol::ProjectId::new(project_id.get()),
            items: listed.to_wire(),
        })
        .is_ok()
    };
    let mut next = Instant::now();
    loop {
        if asked.refresh.swap(false, Ordering::SeqCst) || Instant::now() >= next {
            next = Instant::now() + services.interval;
            // The engine stopped: so does the daemon.
            let Ok(root) = engine.project_root(project_id).await else {
                return;
            };
            let root = root.map(|root| PathBuf::from(root.as_str()));
            listed.refresh(&services, root).await;
            if !send(&listed) {
                return;
            }
        }
        let pulls = asked.more_pulls.swap(false, Ordering::SeqCst);
        let issues = asked.more_issues.swap(false, Ordering::SeqCst);
        if listed.start_more(pulls, issues) {
            if !send(&listed) {
                return;
            }
            listed.read_more(&services).await;
            if !send(&listed) {
                return;
            }
            // Something may have been asked for meanwhile.
            continue;
        }
        tokio::select! {
            () = tokio::time::sleep_until(next) => {}
            () = asked.wake.notified() => {}
        }
    }
}

/// What a follower has read of its project.
#[derive(Debug, Clone, Default)]
struct Listed {
    repo: Option<Repo>,
    pulls: Pages<PullSummary>,
    issues: Pages<OpenIssue>,
    read_at_ms: Option<u64>,
    problem: Option<String>,
    /// The next refresh replaces the pages listed: they are from an
    /// earlier follower, and may be long out of date.
    anew: bool,
}

impl Listed {
    /// Read again what is listed of the repository of the project in
    /// `root` (`None`: the project is gone), or its first pages.
    async fn refresh(&mut self, services: &GithubServices, root: Option<PathBuf>) {
        let repo = match root {
            None => Ok(None),
            // Git blocks until it exits.
            Some(root) => tokio::task::spawn_blocking(move || origin_on_github(&root))
                .await
                .unwrap_or_else(|err| Err(err.to_string())),
        };
        let repo = match repo {
            Ok(repo) => repo,
            Err(reason) => {
                self.problem = Some(reason);
                return;
            }
        };
        if repo != self.repo {
            // Another repository: nothing listed is its.
            *self = Self {
                repo,
                ..Self::default()
            };
        }
        let Some(repo) = &self.repo else {
            self.read_at_ms = Some((services.now_ms)());
            return;
        };
        let (pulls, issues) = (self.pulls.again(), self.issues.again());
        match oneiric_github::open_items(services.gh.as_ref(), repo, Some(&pulls), Some(&issues))
            .await
        {
            Ok(read) => {
                if std::mem::take(&mut self.anew) {
                    self.pulls.items.clear();
                    self.issues.items.clear();
                }
                if let Some(page) = read.pulls {
                    self.pulls.refreshed(page);
                }
                if let Some(page) = read.issues {
                    self.issues.refreshed(page);
                }
                self.problem = None;
                self.read_at_ms = Some((services.now_ms)());
            }
            Err(err) => {
                tracing::debug!(%err, "reading a project's open items failed");
                self.problem = Some(err.to_string());
            }
        }
    }

    /// Mark the kinds asked for that have a next page as being read;
    /// whether any is.
    fn start_more(&mut self, pulls: bool, issues: bool) -> bool {
        self.pulls.loading = pulls && self.pulls.next.is_some();
        self.issues.loading = issues && self.issues.next.is_some();
        self.pulls.loading || self.issues.loading
    }

    /// Read the next page of each kind marked.
    async fn read_more(&mut self, services: &GithubServices) {
        let (pulls, issues) = (self.pulls.more(), self.issues.more());
        let Some(repo) = &self.repo else { return };
        let read =
            oneiric_github::open_items(services.gh.as_ref(), repo, pulls.as_ref(), issues.as_ref())
                .await;
        (self.pulls.loading, self.issues.loading) = (false, false);
        match read {
            Ok(read) => {
                if let Some(page) = read.pulls {
                    self.pulls.append(page);
                }
                if let Some(page) = read.issues {
                    self.issues.append(page);
                }
                self.problem = None;
            }
            Err(err) => {
                tracing::debug!(%err, "reading more of a project's open items failed");
                self.problem = Some(err.to_string());
            }
        }
    }

    fn to_wire(&self) -> WireOpenItems {
        WireOpenItems {
            repository: self.repo.as_ref().map(repository),
            pull_requests: self.pulls.items.iter().map(summary).collect(),
            more_pull_requests: self.pulls.to_wire(),
            issues: self
                .issues
                .items
                .iter()
                .map(|issue| WireOpenIssue {
                    number: issue.number,
                    title: issue.title.clone(),
                    url: issue.url.clone(),
                })
                .collect(),
            more_issues: self.issues.to_wire(),
            read_at_ms: self.read_at_ms,
            problem: self.problem.clone(),
        }
    }
}

/// An open pull request or issue, as [`Pages`] tells them apart and orders
/// them.
trait Item {
    fn number(&self) -> u64;
    fn created_at_ms(&self) -> Option<u64>;
}

impl Item for PullSummary {
    fn number(&self) -> u64 {
        self.number
    }
    fn created_at_ms(&self) -> Option<u64> {
        self.created_at_ms
    }
}

impl Item for OpenIssue {
    fn number(&self) -> u64 {
        self.number
    }
    fn created_at_ms(&self) -> Option<u64> {
        self.created_at_ms
    }
}

/// The pages of a kind read so far, newest first.
#[derive(Debug, Clone)]
struct Pages<T> {
    items: Vec<T>,
    total: u32,
    /// GitHub's cursor to the next page; `None` when all are listed.
    next: Option<String>,
    loading: bool,
}

impl<T> Default for Pages<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            total: 0,
            next: None,
            loading: false,
        }
    }
}

impl<T: Item> Pages<T> {
    /// What a refresh reads: as many as are listed, in one page.
    fn again(&self) -> PageOf {
        PageOf {
            first: self.items.len().clamp(PAGE, MAX_PAGE),
            after: None,
        }
    }

    /// The next page, if it is being read.
    fn more(&self) -> Option<PageOf> {
        let after = self.next.clone().filter(|_| self.loading)?;
        Some(PageOf {
            first: PAGE,
            after: Some(after),
        })
    }

    /// `page` was read again from the newest on. It says all there is to
    /// say down to its last one; of those listed before, the older ones
    /// follow it as they were.
    fn refreshed(&mut self, page: Page<T>) {
        self.total = page.total;
        let end = page.items.last().and_then(Item::created_at_ms);
        let mut older = std::mem::replace(&mut self.items, page.items);
        let seen: HashSet<u64> = self.items.iter().map(Item::number).collect();
        // With no next page, one listed before and not read again is open
        // no more.
        older.retain(|item| {
            page.next.is_some() && !seen.contains(&item.number()) && item.created_at_ms() <= end
        });
        if older.is_empty() {
            self.next = page.next;
        } else {
            self.items.append(&mut older);
        }
    }

    /// `page` is the next one.
    fn append(&mut self, page: Page<T>) {
        self.total = page.total;
        self.next = page.next;
        let seen: HashSet<u64> = self.items.iter().map(Item::number).collect();
        self.items.extend(
            page.items
                .into_iter()
                .filter(|item| !seen.contains(&item.number())),
        );
    }

    fn to_wire(&self) -> WireMoreItems {
        WireMoreItems {
            total: self.total,
            more: self.next.is_some(),
            loading: self.loading,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(number: u64) -> OpenIssue {
        OpenIssue {
            number,
            title: String::new(),
            url: String::new(),
            created_at_ms: Some(number * 1000),
        }
    }

    fn page(
        numbers: impl IntoIterator<Item = u64>,
        total: u32,
        next: Option<&str>,
    ) -> Page<OpenIssue> {
        Page {
            items: numbers.into_iter().map(issue).collect(),
            total,
            next: next.map(str::to_owned),
        }
    }

    fn numbers(pages: &Pages<OpenIssue>) -> Vec<u64> {
        pages.items.iter().map(Item::number).collect()
    }

    #[test]
    fn a_refresh_reads_what_is_listed_but_never_more_than_one_page_holds() {
        let mut pages = Pages::default();
        assert_eq!(pages.again().first, PAGE);
        pages.refreshed(page((1..=25).rev(), 25, None));
        assert_eq!(pages.again().first, 25);
        pages.append(page([], 300, Some("later")));
        pages.items = (1..=250).rev().map(issue).collect();
        assert_eq!(pages.again().first, MAX_PAGE);
    }

    #[test]
    fn a_refresh_keeps_the_older_pages_and_their_cursor() {
        let mut pages = Pages::default();
        pages.refreshed(page([9, 8, 7], 9, Some("after 7")));
        pages.append(page([6, 5, 4], 9, Some("after 4")));
        // 10 was opened and 8 closed; the refresh read down to 7.
        pages.refreshed(page([10, 9, 7], 9, Some("after 7")));
        assert_eq!(numbers(&pages), [10, 9, 7, 6, 5, 4]);
        assert_eq!(pages.next.as_deref(), Some("after 4"));
    }

    #[test]
    fn a_refresh_that_reached_the_end_is_all_there_is() {
        let mut pages = Pages::default();
        pages.refreshed(page([5, 4], 5, Some("after 4")));
        pages.append(page([3, 2, 1], 5, None));
        pages.refreshed(page([5, 4], 2, None));
        assert_eq!(numbers(&pages), [5, 4]);
        assert_eq!(pages.next, None);
        assert_eq!(pages.total, 2);
    }

    #[test]
    fn one_that_moved_between_pages_is_listed_once() {
        let mut pages = Pages::default();
        pages.refreshed(page([5, 4], 5, Some("after 4")));
        pages.append(page([4, 3], 5, None));
        assert_eq!(numbers(&pages), [5, 4, 3]);
    }

    #[test]
    fn more_is_read_only_of_a_kind_that_has_more() {
        let mut listed = Listed::default();
        listed.issues.next = Some("cursor".into());
        assert!(!listed.start_more(true, false));
        assert!(listed.start_more(true, true));
        assert_eq!(listed.pulls.more(), None);
        assert_eq!(
            listed.issues.more().unwrap().after.as_deref(),
            Some("cursor")
        );
    }
}
