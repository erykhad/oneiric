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

/// A `gh` for tests. Clones share their state: a test changes what it
/// answers while the daemon runs, and counts the GraphQL queries it got.
///
/// It answers `--version`, `auth status --json hosts` (signed in as its
/// login, or with no account) and `api graphql` (each branch's pull
/// request from those it was given, in GitHub's own JSON, read from the
/// query's variables as GitHub would).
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
            _ => ran("", "unknown command", false),
        }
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
