//! Test support for other crates, behind the `test-support` feature: a
//! fake `gh` ([`FakeGh`]) that prints what the real one prints for the
//! calls this crate makes, so the daemon can be tested end to end without
//! the user's `gh`, their login, or GitHub.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use oneiric_process::ResolveError;

use crate::pulls::{Checks, PrState, PullRequest, Review};
use crate::run::{Gh, Ran, RunError, Running};
use crate::start::{IssueText, OpenPull};

/// A `gh` for tests. Clones share their state: a test changes what it
/// answers while the daemon runs, and counts the GraphQL queries it got.
///
/// It answers `--version`, `auth status --json hosts` (signed in as its
/// login, or with no account), `api graphql` (each branch's pull request
/// from those it was given, in GitHub's own JSON, read from the query's
/// variables as GitHub would; pages of the open issues and pull requests
/// it was given), a pull request's files, and `issue list`,
/// `issue view` and `pr list` for the open issues and pull requests it was
/// given (a search matches a title holding it, in any case). Every other
/// `pr` call, and every mutation, it keeps, doing nothing.
#[derive(Debug, Clone)]
pub struct FakeGh {
    state: Arc<Mutex<State>>,
}

#[derive(Debug)]
struct State {
    installed: bool,
    login: Option<String>,
    /// By owner, name and branch.
    pulls: HashMap<(String, String, String), PullRequest>,
    queries: usize,
    /// What a branch's panel query answers, by owner, name and branch.
    branches: HashMap<(String, String, String), String>,
    /// What a pull request's overview query answers, by owner, name and
    /// number.
    overviews: HashMap<(String, String, u64), String>,
    /// The branches the last panel query asked about.
    panel_branches: Vec<String>,
    /// How many panel and overview queries it got, of `queries`.
    panel_queries: usize,
    overview_queries: usize,
    /// What a pull request's options query answers, and the page of its
    /// files.
    options: Option<String>,
    files: Option<String>,
    /// How many times its files were read.
    file_reads: usize,
    /// Every other `pr` call and mutation, with what came on its standard
    /// input.
    actions: Vec<(Vec<String>, String)>,
    /// What a failing `api graphql`, or `pr` but `pr list`, prints on
    /// stderr.
    failing: Option<String>,
    /// Open issues and pull requests, by `owner/name`, newest first.
    issues: HashMap<String, Vec<IssueText>>,
    open_pulls: HashMap<String, Vec<OpenPull>>,
    /// Every `issue` and `pr list` call's arguments, in order.
    lists: Vec<Vec<String>>,
    /// Each page of open issues or pull requests it was asked for.
    pages: Vec<AskedPage>,
}

/// A page of open issues or pull requests a [`FakeGh`] was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedPage {
    /// `issues` or `pulls`.
    pub kind: &'static str,
    pub first: usize,
    /// The number of the last one of the page before; `None` for the
    /// first page.
    pub after: Option<u64>,
}

impl Default for FakeGh {
    fn default() -> Self {
        Self::signed_in("octocat")
    }
}

impl FakeGh {
    /// Installed and signed in as `login`, with no pull requests.
    pub fn signed_in(login: &str) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                installed: true,
                login: Some(login.to_owned()),
                pulls: HashMap::new(),
                queries: 0,
                branches: HashMap::new(),
                overviews: HashMap::new(),
                panel_branches: Vec::new(),
                panel_queries: 0,
                overview_queries: 0,
                options: None,
                files: None,
                file_reads: 0,
                actions: Vec::new(),
                failing: None,
                issues: HashMap::new(),
                open_pulls: HashMap::new(),
                lists: Vec::new(),
                pages: Vec::new(),
            })),
        }
    }

    /// Not installed.
    pub fn not_installed() -> Self {
        let gh = Self::default();
        gh.lock().installed = false;
        gh
    }

    /// Installed, with no account.
    pub fn signed_out() -> Self {
        let gh = Self::default();
        gh.lock().login = None;
        gh
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Branch `branch` of `owner/name` has `pull` (its open one, or its
    /// latest) from now on; `None` takes it away.
    pub fn set_pull_request(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
        pull: Option<PullRequest>,
    ) {
        let key = (owner.to_owned(), name.to_owned(), branch.to_owned());
        let mut state = self.lock();
        match pull {
            Some(pull) => state.pulls.insert(key, pull),
            None => state.pulls.remove(&key),
        };
    }

    /// From now on, the Pull requests panel's query for a thread whose
    /// newest branch in `owner/name` is `branch` answers `json`, as GitHub's GraphQL API would (one of
    /// [`recorded`]'s, say). A branch with no answer set gets one with no
    /// pull requests.
    pub fn set_branch_answer(&self, owner: &str, name: &str, branch: &str, json: &str) {
        let key = (owner.to_owned(), name.to_owned(), branch.to_owned());
        self.lock().branches.insert(key, json.to_owned());
    }

    /// From now on, the overview query for pull request `number` of
    /// `owner/name` answers `json`. One with no answer set is not found.
    pub fn set_overview_answer(&self, owner: &str, name: &str, number: u64, json: &str) {
        let key = (owner.to_owned(), name.to_owned(), number);
        self.lock().overviews.insert(key, json.to_owned());
    }

    /// How many of its queries were the Pull requests panel's (a branch's
    /// pull requests) and how many a pull request's overview.
    pub fn panel_queries(&self) -> (usize, usize) {
        let state = self.lock();
        (state.panel_queries, state.overview_queries)
    }

    /// The branches the Pull requests panel's last query asked about, in
    /// order.
    pub fn panel_branches(&self) -> Vec<String> {
        self.lock().panel_branches.clone()
    }

    /// From now on, every pull request's options query answers `json`.
    pub fn set_options_answer(&self, json: &str) {
        self.lock().options = Some(json.to_owned());
    }

    /// From now on, every pull request's files are `json`, as the REST API
    /// lists them; until then it has none.
    pub fn set_files_answer(&self, json: &str) {
        self.lock().files = Some(json.to_owned());
    }

    /// How many times a pull request's files were read.
    pub fn file_reads(&self) -> usize {
        self.lock().file_reads
    }

    /// Every `gh pr` call but `pr list`, and every mutation, it got, with
    /// what came on its standard input.
    pub fn actions(&self) -> Vec<(Vec<String>, String)> {
        self.lock().actions.clone()
    }

    /// From now on, sign in as `login`, or with no account.
    pub fn set_login(&self, login: Option<&str>) {
        self.lock().login = login.map(str::to_owned);
    }

    /// From now on, every GraphQL query and `gh pr` call but `pr list`
    /// fails with `stderr`; `None` makes them answer again.
    pub fn set_failing(&self, stderr: Option<&str>) {
        self.lock().failing = stderr.map(str::to_owned);
    }

    /// `owner/name` has the open issue `issue` from now on, newest of
    /// those it has.
    pub fn add_issue(&self, owner: &str, name: &str, issue: IssueText) {
        self.lock()
            .issues
            .entry(format!("{owner}/{name}"))
            .or_default()
            .insert(0, issue);
    }

    /// Issue `number` of `owner/name` is open no more.
    pub fn close_issue(&self, owner: &str, name: &str, number: u64) {
        if let Some(issues) = self.lock().issues.get_mut(&format!("{owner}/{name}")) {
            issues.retain(|issue| issue.number != number);
        }
    }

    /// `owner/name` has the open pull request `pull` from now on, newest
    /// of those it has.
    pub fn add_open_pull(&self, owner: &str, name: &str, pull: OpenPull) {
        self.lock()
            .open_pulls
            .entry(format!("{owner}/{name}"))
            .or_default()
            .insert(0, pull);
    }

    /// Every `issue` and `pr list` call it got, its arguments in order.
    pub fn lists(&self) -> Vec<Vec<String>> {
        self.lock().lists.clone()
    }

    /// Each page of open issues or pull requests it was asked for, in
    /// order.
    pub fn pages(&self) -> Vec<AskedPage> {
        self.lock().pages.clone()
    }

    /// How many GraphQL queries it has answered or failed.
    pub fn queries(&self) -> usize {
        self.lock().queries
    }

    fn answer(&self, args: &[String], input: &str) -> Ran {
        let mut state = self.lock();
        match args.first().map(String::as_str) {
            Some("--version") => ran(
                "gh version 2.106.0 (2026-11-25)\nhttps://github.com/cli/cli/releases/tag/v2.106.0\n",
                "",
                true,
            ),
            Some("auth") => {
                let accounts = match &state.login {
                    Some(login) => serde_json::json!([{
                        "state": "success", "active": true, "host": "github.com",
                        "login": login, "tokenSource": "keyring", "gitProtocol": "https"
                    }]),
                    None => serde_json::json!([]),
                };
                let hosts = if state.login.is_some() {
                    serde_json::json!({ "github.com": accounts })
                } else {
                    serde_json::json!({})
                };
                ran(
                    &serde_json::json!({ "hosts": hosts }).to_string(),
                    "",
                    state.login.is_some(),
                )
            }
            // A `gh pr` command that acts, or a mutation: its text is on the
            // input.
            _ if (args.first().is_some_and(|arg| arg == "pr")
                && args.get(1).is_none_or(|arg| arg != "list"))
                || args.iter().any(|arg| arg == "--input") =>
            {
                state.actions.push((args.to_vec(), input.to_owned()));
                match &state.failing {
                    Some(stderr) => ran("", stderr, false),
                    None => ran("", "", true),
                }
            }
            Some("api") if args.get(1).is_some_and(|arg| arg.starts_with("repos/")) => {
                state.file_reads += 1;
                match &state.failing {
                    Some(stderr) => ran("", stderr, false),
                    None => ran(state.files.as_deref().unwrap_or("[]"), "", true),
                }
            }
            Some("api") => {
                state.queries += 1;
                if let Some(stderr) = &state.failing {
                    return ran("", stderr, false);
                }
                if state.login.is_none() {
                    return ran(
                        "",
                        "To get started with GitHub CLI, please run:  gh auth login",
                        false,
                    );
                }
                let fields = fields(args);
                if let (Some(owner), Some(name)) = (fields.get("o"), fields.get("n")) {
                    let (owner, name) = ((*owner).to_owned(), (*name).to_owned());
                    if fields.contains_key("pullsFirst") || fields.contains_key("issuesFirst") {
                        let answer = open_items(&mut state, &format!("{owner}/{name}"), &fields);
                        return ran(&answer.to_string(), "", true);
                    }
                    if let Some(branch) = fields.get("h0") {
                        state.panel_queries += 1;
                        state.panel_branches = (0..)
                            .map_while(|i| fields.get(format!("h{i}").as_str()))
                            .map(|branch| (*branch).to_owned())
                            .collect();
                        let key = (owner, name, (*branch).to_owned());
                        let answer = state.branches.get(&key).cloned().unwrap_or_else(|| {
                            r#"{"data":{"repository":{"defaultBranchRef":{"name":"main"},"h0":{"nodes":[]}}}}"#.to_owned()
                        });
                        return ran(&answer, "", true);
                    }
                    if fields.contains_key("pull") {
                        let answer = state.options.as_deref().unwrap_or(NOTHING_OFFERED);
                        return ran(answer, "", true);
                    }
                    if fields.contains_key("target") {
                        return ran(NOTHING_OFFERED, "", true);
                    }
                    if let Some(number) = fields.get("number").and_then(|n| n.parse().ok()) {
                        state.overview_queries += 1;
                        return match state.overviews.get(&(owner, name, number)) {
                            Some(answer) => ran(answer, "", true),
                            None => ran(
                                &format!(
                                    r#"{{"data":{{"repository":{{"pullRequest":null}}}},"errors":[{{"type":"NOT_FOUND","message":"Could not resolve to a PullRequest with the number of {number}."}}]}}"#
                                ),
                                "gh: Could not resolve to a PullRequest",
                                false,
                            ),
                        };
                    }
                }
                ran(&graphql(&state.pulls, args).to_string(), "", true)
            }
            Some("issue" | "pr") => {
                state.lists.push(args.to_vec());
                if state.login.is_none() {
                    return ran(
                        "",
                        "To get started with GitHub CLI, please run:  gh auth login",
                        false,
                    );
                }
                lists(&state, args)
            }
            _ => ran("", "unknown command", false),
        }
    }
}

/// A pull request with nothing set, no review started and nothing offered.
const NOTHING_OFFERED: &str =
    r#"{"data":{"repository":{"pullRequest":{"id":"PR_1","body":"","pending":{"nodes":[]}}}}}"#;

/// The value after `flag` in `args`.
fn flag<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

/// `gh issue list`, `gh issue view`, `gh pr list` or `gh pr view`, as `gh`
/// prints them. A viewed pull request is an open one's, into `main`, with
/// no description.
fn lists(state: &State, args: &[String]) -> Ran {
    let repo = flag(args, "--repo").unwrap_or_default();
    let limit = flag(args, "--limit")
        .and_then(|limit| limit.parse().ok())
        .unwrap_or(30);
    let search = flag(args, "--search").unwrap_or_default().to_lowercase();
    let matches = |title: &str| title.to_lowercase().contains(&search);
    let issues = state
        .issues
        .get(repo)
        .map(Vec::as_slice)
        .unwrap_or_default();
    match (args[0].as_str(), args.get(1).map(String::as_str)) {
        ("issue", Some("list")) => {
            let found: Vec<serde_json::Value> = issues
                .iter()
                .filter(|issue| matches(&issue.title))
                .take(limit)
                .map(|issue| {
                    serde_json::json!({
                        "number": issue.number, "title": issue.title, "url": issue.url
                    })
                })
                .collect();
            ran(&serde_json::json!(found).to_string(), "", true)
        }
        ("issue", Some("view")) => {
            let number: Option<u64> = args.get(2).and_then(|number| number.parse().ok());
            match issues.iter().find(|issue| Some(issue.number) == number) {
                Some(issue) => ran(
                    &serde_json::json!({
                        "number": issue.number, "title": issue.title,
                        "url": issue.url, "body": issue.body
                    })
                    .to_string(),
                    "",
                    true,
                ),
                None => ran(
                    "",
                    &format!(
                        "GraphQL: Could not resolve to an issue or pull request with the number of {}.",
                        args.get(2).map_or("", String::as_str)
                    ),
                    false,
                ),
            }
        }
        ("pr", Some("list")) => {
            let pulls = state
                .open_pulls
                .get(repo)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let found: Vec<serde_json::Value> = pulls
                .iter()
                .filter(|pull| matches(&pull.title))
                .take(limit)
                .map(|pull| {
                    serde_json::json!({
                        "number": pull.number, "title": pull.title, "url": pull.url,
                        "headRefName": pull.branch, "isCrossRepository": pull.from_fork
                    })
                })
                .collect();
            ran(&serde_json::json!(found).to_string(), "", true)
        }
        ("pr", Some("view")) => {
            let number: Option<u64> = args.get(2).and_then(|number| number.parse().ok());
            let pulls = state.open_pulls.get(repo).into_iter().flatten();
            match pulls.into_iter().find(|pull| Some(pull.number) == number) {
                Some(pull) => ran(
                    &serde_json::json!({
                        "number": pull.number, "title": pull.title, "url": pull.url,
                        "body": "", "headRefName": pull.branch, "baseRefName": "main"
                    })
                    .to_string(),
                    "",
                    true,
                ),
                None => ran("", "no pull requests found", false),
            }
        }
        _ => ran("", "unknown command", false),
    }
}

fn ran(stdout: &str, stderr: &str, success: bool) -> Ran {
    Ran {
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
        success,
    }
}

/// GitHub's answer to the query in `args`: `r{i}` for each repository
/// (`o{i}`, `n{i}`), `h{j}` in it for each branch (`h{i}_{j}`).
fn graphql(
    pulls: &HashMap<(String, String, String), PullRequest>,
    args: &[String],
) -> serde_json::Value {
    let fields = fields(args);
    let mut data = BTreeMap::new();
    for r in 0.. {
        let (Some(owner), Some(name)) = (
            fields.get(format!("o{r}").as_str()),
            fields.get(format!("n{r}").as_str()),
        ) else {
            break;
        };
        let mut repo = BTreeMap::new();
        for h in 0.. {
            let Some(branch) = fields.get(format!("h{r}_{h}").as_str()) else {
                break;
            };
            let key = (
                (*owner).to_owned(),
                (*name).to_owned(),
                (*branch).to_owned(),
            );
            let nodes: Vec<serde_json::Value> = pulls.get(&key).map(node).into_iter().collect();
            repo.insert(format!("h{h}"), serde_json::json!({ "nodes": nodes }));
        }
        data.insert(format!("r{r}"), serde_json::json!(repo));
    }
    serde_json::json!({ "data": data })
}

/// GitHub's answer to a query for a page of `repo`'s open pull requests,
/// issues or both. A page's cursor is the number of its last one.
fn open_items(state: &mut State, repo: &str, fields: &HashMap<&str, &str>) -> serde_json::Value {
    let pulls: Vec<(u64, serde_json::Value)> = state
        .open_pulls
        .get(repo)
        .into_iter()
        .flatten()
        .map(|pull| {
            let node = serde_json::json!({
                "number": pull.number, "title": pull.title, "url": pull.url,
                "state": "OPEN", "isDraft": false, "createdAt": opened_at(pull.number),
                "author": { "login": "octocat" }, "reviewDecision": null,
                "baseRefName": "main", "headRefName": pull.branch,
                "isCrossRepository": pull.from_fork, "comments": { "totalCount": 0 },
                "commits": { "nodes": [] }
            });
            (pull.number, node)
        })
        .collect();
    let issues: Vec<(u64, serde_json::Value)> = state
        .issues
        .get(repo)
        .into_iter()
        .flatten()
        .map(|issue| {
            let node = serde_json::json!({
                "number": issue.number, "title": issue.title, "url": issue.url,
                "createdAt": opened_at(issue.number)
            });
            (issue.number, node)
        })
        .collect();
    let mut repository = BTreeMap::new();
    for (kind, all) in [("pulls", pulls), ("issues", issues)] {
        let Some(first) = fields
            .get(format!("{kind}First").as_str())
            .and_then(|first| first.parse::<usize>().ok())
        else {
            continue;
        };
        let after = fields
            .get(format!("{kind}After").as_str())
            .and_then(|after| after.parse::<u64>().ok());
        state.pages.push(AskedPage { kind, first, after });
        let total = all.len();
        let mut rest = all
            .into_iter()
            .filter(|(number, _)| after.is_none_or(|after| *number < after))
            .peekable();
        let page: Vec<_> = rest.by_ref().take(first).collect();
        let end = page.last().map(|(number, _)| number.to_string());
        repository.insert(
            kind,
            serde_json::json!({
                "totalCount": total,
                "pageInfo": { "hasNextPage": rest.peek().is_some(), "endCursor": end },
                "nodes": page.into_iter().map(|(_, node)| node).collect::<Vec<_>>()
            }),
        );
    }
    serde_json::json!({ "data": { "repository": repository } })
}

/// When the fake's issue or pull request `number` was opened: a higher
/// number later, as on GitHub.
fn opened_at(number: u64) -> String {
    format!(
        "2026-12-{:02}T{:02}:{:02}:00Z",
        1 + number / 1440 % 28,
        number / 60 % 24,
        number % 60
    )
}

/// The query's variables, `-f` and `-F` alike, by name.
fn fields(args: &[String]) -> HashMap<&str, &str> {
    args.windows(2)
        .filter(|pair| pair[0] == "-f" || pair[0] == "-F")
        .filter_map(|pair| pair[1].split_once('='))
        .filter(|(name, _)| *name != "query")
        .collect()
}

/// Answers recorded from GitHub through gh 2.106.0 (2026-12-20), for
/// [`FakeGh::set_branch_answer`] and [`FakeGh::set_overview_answer`].
pub mod recorded {
    /// The panel's query for branches `t3/pr-panel` and `t3/git-button` of
    /// erykhad/oneiric: #75, open, and #68, merged.
    pub const THREAD_PULL_REQUESTS: &str =
        include_str!("../fixtures/graphql-thread-pull-requests.json");
    /// The overview of erykhad/oneiric#75: open, passing checks, stacked
    /// on #73.
    pub const OVERVIEW_75: &str = include_str!("../fixtures/graphql-pull-request-stacked.json");
    /// The overview of erykhad/oneiric#11: merged, reviewed.
    pub const OVERVIEW_11: &str = include_str!("../fixtures/graphql-pull-request-reviewed.json");
}

/// `pull` as GitHub's GraphQL API sends it.
fn node(pull: &PullRequest) -> serde_json::Value {
    let (state, draft) = match pull.state {
        PrState::Open => ("OPEN", false),
        PrState::Draft => ("OPEN", true),
        PrState::Merged => ("MERGED", false),
        PrState::Closed => ("CLOSED", false),
    };
    let rollup = pull.checks.map(|checks| {
        serde_json::json!({ "state": match checks {
            Checks::Passing => "SUCCESS",
            Checks::Failing => "FAILURE",
            Checks::Pending => "PENDING",
        } })
    });
    serde_json::json!({
        "number": pull.number,
        "title": pull.title,
        "url": pull.url,
        "state": state,
        "isDraft": draft,
        "reviewDecision": pull.review.map(|review| match review {
            Review::Approved => "APPROVED",
            Review::ChangesRequested => "CHANGES_REQUESTED",
            Review::ReviewRequired => "REVIEW_REQUIRED",
        }),
        "baseRefName": pull.base_branch,
        "isCrossRepository": false,
        "commits": { "nodes": [{ "commit": { "statusCheckRollup": rollup } }] },
    })
}

impl Gh for FakeGh {
    fn locate(&self) -> Result<PathBuf, ResolveError> {
        if self.lock().installed {
            Ok(PathBuf::from(if cfg!(windows) {
                r"C:\Program Files\GitHub CLI\gh.exe"
            } else {
                "/usr/bin/gh"
            }))
        } else {
            Err(ResolveError::NotFound("gh".into()))
        }
    }

    fn run_with_input(&self, args: Vec<String>, input: String) -> Running {
        let answered = if self.lock().installed {
            Ok(self.answer(&args, &input))
        } else {
            Err(RunError::NotFound("gh was not found on PATH".into()))
        };
        Box::pin(async move { answered })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{GhCheck, SignIn, check};
    use crate::pulls::{Head, pull_requests};
    use crate::remote::Repo;

    fn pull(number: u64) -> PullRequest {
        PullRequest {
            number,
            title: format!("PR {number}"),
            url: format!("https://github.com/o/n/pull/{number}"),
            state: PrState::Open,
            review: Some(Review::Approved),
            checks: Some(Checks::Failing),
            base_branch: "main".into(),
        }
    }

    #[tokio::test]
    async fn the_fake_answers_as_gh_does() {
        let gh = FakeGh::signed_in("octocat");
        let checked = check(&gh).await;
        assert!(
            matches!(&checked, GhCheck::Found { version: Some(v), sign_in: SignIn::SignedIn { login }, .. }
                if v == "2.106.0" && login == "octocat"),
            "{checked:?}"
        );
        gh.set_pull_request("o", "n", "b", Some(pull(7)));
        let heads = [
            Head::new(Repo::new("o", "n"), "b"),
            Head::new(Repo::new("o", "n"), "other"),
        ];
        assert_eq!(
            pull_requests(&gh, &heads).await.unwrap(),
            [Some(pull(7)), None]
        );
        assert_eq!(gh.queries(), 1);
        assert!(matches!(
            check(&FakeGh::signed_out()).await,
            GhCheck::Found {
                sign_in: SignIn::SignedOut,
                ..
            }
        ));
        assert!(matches!(
            check(&FakeGh::not_installed()).await,
            GhCheck::Missing { .. }
        ));
    }

    #[tokio::test]
    async fn the_fake_answers_the_panels_queries_with_what_it_was_given() {
        let gh = FakeGh::signed_in("erykhad");
        let repo = Repo::new("erykhad", "oneiric");
        gh.set_branch_answer(
            "erykhad",
            "oneiric",
            "t3/pr-panel",
            recorded::THREAD_PULL_REQUESTS,
        );
        gh.set_overview_answer("erykhad", "oneiric", 75, recorded::OVERVIEW_75);
        for (branch, count) in [("t3/pr-panel", 2), ("other", 0)] {
            let pulls = crate::thread_pull_requests(&gh, &repo, &[branch.into()], Some(branch))
                .await
                .unwrap();
            assert_eq!(pulls.len(), count, "{branch}");
        }
        let overview = crate::pull_request_overview(&gh, &repo, 75).await.unwrap();
        assert_eq!(overview.map(|pull| pull.number), Some(75));
        assert_eq!(
            crate::pull_request_overview(&gh, &repo, 9).await.unwrap(),
            None
        );
        assert_eq!(gh.panel_queries(), (2, 2));
    }

    #[tokio::test]
    async fn the_fake_lists_and_shows_issues_and_open_pulls_as_gh_does() {
        let gh = FakeGh::signed_in("octocat");
        let repo = Repo::new("o", "n");
        let csv = IssueText {
            number: 418,
            title: "CSV export breaks on emoji".into(),
            url: "https://github.com/o/n/issues/418".into(),
            body: "Exports with 🎉 fail.".into(),
        };
        gh.add_issue("o", "n", csv.clone());
        gh.add_issue(
            "o",
            "n",
            IssueText {
                number: 421,
                title: "Retry failed exports".into(),
                url: "https://github.com/o/n/issues/421".into(),
                body: String::new(),
            },
        );
        let pull = OpenPull {
            number: 131,
            title: "Rate-limit /api/export".into(),
            url: "https://github.com/o/n/pull/131".into(),
            branch: "eng-412-rate-limit".into(),
            from_fork: false,
        };
        gh.add_open_pull("o", "n", pull.clone());
        let numbers = |issues: Vec<crate::Issue>| -> Vec<u64> {
            issues.into_iter().map(|issue| issue.number).collect()
        };
        assert_eq!(
            numbers(crate::open_issues(&gh, &repo, "", 10).await.unwrap()),
            [421, 418]
        );
        assert_eq!(
            numbers(crate::open_issues(&gh, &repo, "csv", 10).await.unwrap()),
            [418]
        );
        assert_eq!(
            numbers(crate::open_issues(&gh, &repo, "", 1).await.unwrap()),
            [421]
        );
        assert_eq!(crate::issue(&gh, &repo, 418).await.unwrap(), csv);
        assert!(crate::issue(&gh, &repo, 1).await.is_err());
        assert_eq!(
            crate::open_pulls(&gh, &repo, "rate", 10).await.unwrap(),
            [pull]
        );
        assert_eq!(gh.lists().len(), 6);
        assert!(
            crate::open_issues(&FakeGh::signed_out(), &repo, "", 10)
                .await
                .is_err()
        );
    }
}
