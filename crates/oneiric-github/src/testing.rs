//! Test support for other crates, behind the `test-support` feature: a
//! fake `gh` ([`FakeGh`]) that prints what the real one prints for the
//! calls this crate makes, so the daemon can be tested end to end without
//! the user's `gh`, their login, or GitHub.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use oneiric_process::ResolveError;

use crate::pulls::{Checks, MergeState, PrState, PullRequest, Review};
use crate::run::{Gh, Ran, RunError, Running};

/// A `gh` for tests. Clones share their state: a test changes what it
/// answers while the daemon runs, and counts the GraphQL queries it got.
///
/// It answers `--version`, `auth status --json hosts` (signed in as its
/// login, or with no account), `api graphql` (each branch's pull
/// request from those it was given, in GitHub's own JSON, read from the
/// query's variables as GitHub would), and the `pr` commands the git
/// button runs: `pr create` (a new open or draft pull request, refused if
/// the branch has one open, as gh does), `pr update-branch` (it runs the
/// test's hook, which plays GitHub rewriting the branch) and `pr merge`
/// (merged, or refused with what [`FakeGh::block_merges`] gave). It keeps
/// every `pr` command it got ([`FakeGh::pr_commands`]).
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
    /// What a failing `api graphql` prints on stderr.
    failing: Option<String>,
    /// Every `pr` command, as its arguments.
    pr_commands: Vec<Vec<String>>,
    /// What a refused `pr merge` prints on stderr.
    merge_blocked: Option<String>,
    /// What `pr update-branch` does to the branch, as GitHub would.
    on_update_branch: Option<Hook>,
    next_number: u64,
}

/// What a test does when the fake `gh pr update-branch` runs: given the
/// repository (`owner/name`), the pull request's branch and whether it
/// rebases, it changes the remote as GitHub would.
pub type UpdateHook = Arc<dyn Fn(&str, &str, bool) + Send + Sync>;

/// An [`UpdateHook`], which says nothing of itself when debugged.
#[derive(Clone)]
struct Hook(UpdateHook);

impl std::fmt::Debug for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UpdateHook")
    }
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
                failing: None,
                pr_commands: Vec::new(),
                merge_blocked: None,
                on_update_branch: None,
                next_number: 1,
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

    /// From now on, sign in as `login`, or with no account.
    pub fn set_login(&self, login: Option<&str>) {
        self.lock().login = login.map(str::to_owned);
    }

    /// From now on, every GraphQL query fails with `stderr`; `None` makes
    /// them answer again.
    pub fn set_failing(&self, stderr: Option<&str>) {
        self.lock().failing = stderr.map(str::to_owned);
    }

    /// Every `pr` command it got so far, as its arguments after `pr`.
    pub fn pr_commands(&self) -> Vec<Vec<String>> {
        self.lock().pr_commands.clone()
    }

    /// From now on, `pr merge` is refused with `stderr`, as for a pull
    /// request branch protection blocks; `None` lets merges through.
    pub fn block_merges(&self, stderr: Option<&str>) {
        self.lock().merge_blocked = stderr.map(str::to_owned);
    }

    /// What `pr update-branch` does from now on: `hook` gets the
    /// repository, the branch and whether it rebases.
    pub fn on_update_branch(&self, hook: impl Fn(&str, &str, bool) + Send + Sync + 'static) {
        self.lock().on_update_branch = Some(Hook(Arc::new(hook)));
    }

    /// The number the next pull request it opens gets.
    pub fn set_next_number(&self, number: u64) {
        self.lock().next_number = number;
    }

    /// The pull request branch `branch` of `owner/name` has now.
    pub fn pull_request(&self, owner: &str, name: &str, branch: &str) -> Option<PullRequest> {
        let key = (owner.to_owned(), name.to_owned(), branch.to_owned());
        self.lock().pulls.get(&key).cloned()
    }

    /// How many GraphQL queries it has answered or failed.
    pub fn queries(&self) -> usize {
        self.lock().queries
    }

    fn answer(&self, args: &[String]) -> Ran {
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
                ran(&graphql(&state.pulls, args).to_string(), "", true)
            }
            Some("pr") => {
                state.pr_commands.push(args[1..].to_vec());
                if state.login.is_none() {
                    return ran(
                        "",
                        "To get started with GitHub CLI, please run:  gh auth login",
                        false,
                    );
                }
                let hook = state.on_update_branch.clone();
                let answered = pr(&mut state, args);
                drop(state);
                match answered {
                    PrAnswer::Ran(answer) => answer,
                    PrAnswer::Update {
                        repo,
                        branch,
                        rebase,
                    } => {
                        if let Some(Hook(hook)) = hook {
                            hook(&repo, &branch, rebase);
                        }
                        ran("", "", true)
                    }
                }
            }
            _ => ran("", "unknown command", false),
        }
    }
}

enum PrAnswer {
    Ran(Ran),
    /// `pr update-branch` on this branch: the hook runs, unlocked.
    Update {
        repo: String,
        branch: String,
        rebase: bool,
    },
}

/// What `flag`'s value is in `args`.
fn flag<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

/// The fake's answer to `gh pr <command> -R owner/name …`.
fn pr(state: &mut State, args: &[String]) -> PrAnswer {
    let Some((owner, name)) = flag(args, "-R").and_then(|repo| repo.split_once('/')) else {
        return PrAnswer::Ran(ran("", "the fake gh needs -R owner/name", false));
    };
    let (owner, name) = (owner.to_owned(), name.to_owned());
    // The pull request a number names, with its branch.
    let numbered = |state: &State| {
        let number: u64 = args.get(4)?.parse().ok()?;
        state
            .pulls
            .iter()
            .find(|((o, n, _), pull)| *o == owner && *n == name && pull.number == number)
            .map(|((_, _, branch), pull)| (branch.clone(), pull.clone()))
    };
    match args.get(1).map(String::as_str) {
        Some("create") => {
            let base = flag(args, "--base").unwrap_or("main");
            let (Some(head), Some(title), Some(_body)) = (
                flag(args, "--head"),
                flag(args, "--title"),
                flag(args, "--body"),
            ) else {
                return PrAnswer::Ran(ran("", "the fake gh needs every pr create flag", false));
            };
            let key = (owner.clone(), name.clone(), head.to_owned());
            if let Some(open) = state
                .pulls
                .get(&key)
                .filter(|pull| matches!(pull.state, PrState::Open | PrState::Draft))
            {
                return PrAnswer::Ran(ran(
                    "",
                    &format!(
                        "a pull request for branch \"{head}\" into branch \"{base}\" already exists:\n{}",
                        open.url
                    ),
                    false,
                ));
            }
            let number = state.next_number;
            state.next_number += 1;
            let url = format!("https://github.com/{owner}/{name}/pull/{number}");
            state.pulls.insert(
                key,
                PullRequest {
                    number,
                    title: title.to_owned(),
                    url: url.clone(),
                    state: if args.iter().any(|arg| arg == "--draft") {
                        PrState::Draft
                    } else {
                        PrState::Open
                    },
                    review: None,
                    checks: None,
                    base_branch: base.to_owned(),
                    merge_state: None,
                },
            );
            PrAnswer::Ran(ran(&format!("{url}\n"), "", true))
        }
        Some("update-branch") => match numbered(state) {
            Some((branch, _)) => PrAnswer::Update {
                repo: format!("{owner}/{name}"),
                branch,
                rebase: args.iter().any(|arg| arg == "--rebase"),
            },
            None => PrAnswer::Ran(ran("", "no pull requests found", false)),
        },
        Some("merge") => {
            if let Some(stderr) = &state.merge_blocked {
                return PrAnswer::Ran(ran("", stderr, false));
            }
            match numbered(state) {
                Some((branch, mut pull)) => {
                    pull.state = PrState::Merged;
                    state.pulls.insert((owner, name, branch), pull);
                    PrAnswer::Ran(ran("", "", true))
                }
                None => PrAnswer::Ran(ran("", "no pull requests found", false)),
            }
        }
        _ => PrAnswer::Ran(ran("", "unknown command", false)),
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
    let fields: HashMap<&str, &str> = args
        .windows(2)
        .filter(|pair| pair[0] == "-f")
        .filter_map(|pair| pair[1].split_once('='))
        .collect();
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
        "mergeStateStatus": pull.merge_state.map(|state| match state {
            MergeState::Clean => "CLEAN",
            MergeState::Unstable => "UNSTABLE",
            MergeState::Behind => "BEHIND",
            MergeState::Blocked => "BLOCKED",
            MergeState::Dirty => "DIRTY",
            MergeState::Draft => "DRAFT",
            MergeState::Unknown => "UNKNOWN",
        }),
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

    fn run(&self, args: Vec<String>) -> Running {
        let answered = if self.lock().installed {
            Ok(self.answer(&args))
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
            merge_state: Some(MergeState::Behind),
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
}
