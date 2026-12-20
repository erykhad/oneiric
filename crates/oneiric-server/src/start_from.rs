//! What a thread's worktree starts from (ADR 0019): making it there, in
//! the worktree effect, and listing what a client may pick.
//!
//! Making it: a new branch from the current commit, or from `origin`'s
//! default branch after fetching `origin` (the last fetched one if the
//! fetch fails, offline say; the current commit with no `origin`); an
//! existing branch, fetched from `origin` first when it has one; or a pull
//! request's head, fetched from `origin` and checked out tracking it. For
//! an issue whose text was asked for, the issue is read through the
//! user's `gh` and becomes the thread's first message.
//!
//! Listing, for `find_start_points`: branches from git, open pull
//! requests and issues of the project's `origin` on GitHub through `gh`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use oneiric_core::{ProjectRoot, StartFrom};
use oneiric_git::{Checkout, Git, ORIGIN};
use oneiric_github::{Gh, IssueText, Repo};
use oneiric_protocol::ServerMessage;
use oneiric_protocol::start::{WireStartKind, WireStartPoint};

/// The most start points one `find_start_points` lists.
pub(crate) const MAX_START_POINTS: usize = 20;

/// Make the worktree of `repo` at `path` on `branch`, from `start`, and
/// return the first message drafted for the thread, if `start` asks for
/// one; or say why it could not be made.
pub(crate) async fn make(
    repo: PathBuf,
    path: PathBuf,
    branch: String,
    start: StartFrom,
    gh: Arc<dyn Gh>,
) -> Result<Option<String>, String> {
    let git = Git::find().map_err(|err| err.to_string())?;
    let made = {
        let (git, repo, start) = (git.clone(), repo.clone(), start.clone());
        tokio::task::spawn_blocking(move || check_out(&git, &repo, &path, &branch, &start))
            .await
            .map_err(|err| format!("making the worktree failed: {err}"))?
    };
    made.map_err(|err| {
        tracing::warn!(repo = %repo.display(), %err, "could not make a worktree");
        err.to_string()
    })?;
    let StartFrom::Issue {
        number,
        title,
        seed: true,
    } = start
    else {
        return Ok(None);
    };
    let read = match github_repo(&git, &repo).await {
        Ok(on_github) => oneiric_github::issue(gh.as_ref(), &on_github, number)
            .await
            .map_err(|err| err.to_string()),
        Err(err) => Err(err),
    };
    Ok(Some(match read {
        Ok(issue) => issue_seed(&issue),
        // The worktree is there all the same: the first message names the
        // issue, and the agent can read it itself.
        Err(err) => {
            tracing::warn!(number, %err, "could not read the issue for a first message");
            issue_seed(&IssueText {
                number,
                title,
                url: String::new(),
                body: String::new(),
            })
        }
    }))
}

/// Check out `start` in a new worktree at `path`; git blocks until it
/// exits.
fn check_out(
    git: &Git,
    repo: &Path,
    path: &Path,
    branch: &str,
    start: &StartFrom,
) -> Result<(), oneiric_git::GitError> {
    match start {
        StartFrom::CurrentCommit => git.add_worktree(
            repo,
            path,
            Checkout::NewBranch {
                branch,
                from: "HEAD",
            },
        ),
        StartFrom::DefaultBranch | StartFrom::Issue { .. } => {
            let from = default_start(git, repo)?;
            git.add_worktree(
                repo,
                path,
                Checkout::NewBranch {
                    branch,
                    from: &from,
                },
            )
        }
        StartFrom::Branch { .. } => {
            // Fresh from origin when it has the branch; a local-only one
            // is not there to fetch, and is checked out as it is.
            if git.has_origin(repo)? {
                let _ = git.fetch_origin_branch(repo, branch);
            }
            git.add_worktree(repo, path, Checkout::Existing { branch })
        }
        StartFrom::PullRequest { .. } => {
            git.fetch_origin_branch(repo, branch)?;
            git.add_worktree(repo, path, Checkout::Existing { branch })
        }
    }
}

/// Where a new branch starts: `origin`'s default branch after a fetch, as
/// last fetched if the fetch fails, or the current commit with no
/// `origin`.
fn default_start(git: &Git, repo: &Path) -> Result<String, oneiric_git::GitError> {
    if !git.has_origin(repo)? {
        return Ok("HEAD".to_owned());
    }
    if let Err(err) = git.fetch_origin(repo) {
        tracing::warn!(repo = %repo.display(), %err, "could not fetch origin; branching from what was last fetched");
    }
    git.find_origin_default(repo)
}

/// The thread's first message for `issue`: its number and title, its
/// address, then its description.
pub(crate) fn issue_seed(issue: &IssueText) -> String {
    let mut seed = format!("Issue #{}: {}", issue.number, issue.title.trim());
    if !issue.url.is_empty() {
        seed.push('\n');
        seed.push_str(&issue.url);
    }
    let body = issue.body.trim();
    if !body.is_empty() {
        seed.push_str("\n\n");
        seed.push_str(body);
    }
    seed
}

/// The GitHub repository `repo`'s `origin` points at.
async fn github_repo(git: &Git, repo: &Path) -> Result<Repo, String> {
    let (git, folder) = (git.clone(), repo.to_owned());
    let url = tokio::task::spawn_blocking(move || git.remote_url(&folder, ORIGIN))
        .await
        .map_err(|err| format!("reading origin did not finish: {err}"))?
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("This project has no {ORIGIN} remote."))?;
    Repo::from_remote_url(&url).ok_or_else(|| format!("This project's {ORIGIN} is not on GitHub."))
}

/// Why there are no start points, as the reply says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoPoints {
    Rejected(String),
    Failed(String),
}

/// What project folder `root` (`None`: there is no such project) can
/// start from, of `kind`, matching `query`; with where a new branch
/// starts, if known without asking `origin`.
pub(crate) async fn find(
    root: Option<ProjectRoot>,
    kind: WireStartKind,
    query: String,
    gh: Arc<dyn Gh>,
) -> Result<(Option<String>, Vec<WireStartPoint>), NoPoints> {
    let root = root.ok_or_else(|| NoPoints::Rejected("There is no such project.".into()))?;
    let repo = PathBuf::from(root.as_str());
    let git = Git::find().map_err(|err| NoPoints::Failed(err.to_string()))?;
    let base = {
        let (git, repo) = (git.clone(), repo.clone());
        tokio::task::spawn_blocking(move || git.origin_default(&repo))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
    };
    let points = match kind {
        WireStartKind::Branch => {
            let (git, repo) = (git.clone(), repo.clone());
            tokio::task::spawn_blocking(move || git.branches(&repo, &query, MAX_START_POINTS))
                .await
                .map_err(|err| NoPoints::Failed(format!("listing branches did not finish: {err}")))?
                .map_err(|err| NoPoints::Failed(err.to_string()))?
                .into_iter()
                .map(|branch| WireStartPoint::Branch {
                    name: branch.name,
                    local: branch.local,
                })
                .collect()
        }
        WireStartKind::PullRequest => {
            let on_github = github_repo(&git, &repo).await.map_err(NoPoints::Failed)?;
            oneiric_github::open_pulls(gh.as_ref(), &on_github, &query, MAX_START_POINTS)
                .await
                .map_err(|err| NoPoints::Failed(err.to_string()))?
                .into_iter()
                .map(|pull| WireStartPoint::PullRequest {
                    number: pull.number,
                    title: pull.title,
                    branch: pull.branch,
                    from_fork: pull.from_fork,
                })
                .collect()
        }
        WireStartKind::Issue => {
            let on_github = github_repo(&git, &repo).await.map_err(NoPoints::Failed)?;
            oneiric_github::open_issues(gh.as_ref(), &on_github, &query, MAX_START_POINTS)
                .await
                .map_err(|err| NoPoints::Failed(err.to_string()))?
                .into_iter()
                .map(|issue| WireStartPoint::Issue {
                    branch: oneiric_core::issue_branch(issue.number, &issue.title),
                    number: issue.number,
                    title: issue.title,
                })
                .collect()
        }
    };
    Ok((base, points))
}

/// The reply to request `request_id`.
pub(crate) fn reply(
    request_id: u64,
    found: Result<(Option<String>, Vec<WireStartPoint>), NoPoints>,
) -> ServerMessage {
    match found {
        Ok((base, points)) => ServerMessage::StartPoints {
            request_id,
            base,
            points,
        },
        Err(NoPoints::Rejected(reason)) => ServerMessage::Rejected { request_id, reason },
        Err(NoPoints::Failed(reason)) => ServerMessage::Failed { request_id, reason },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_issues_first_message_is_its_title_address_and_description() {
        let issue = IssueText {
            number: 418,
            title: "CSV export breaks on emoji ".into(),
            url: "https://github.com/acme/web/issues/418".into(),
            body: "\nExports with 🎉 fail.\n".into(),
        };
        assert_eq!(
            issue_seed(&issue),
            "Issue #418: CSV export breaks on emoji\n\
             https://github.com/acme/web/issues/418\n\n\
             Exports with 🎉 fail."
        );
        let bare = IssueText {
            url: String::new(),
            body: String::new(),
            ..issue
        };
        assert_eq!(issue_seed(&bare), "Issue #418: CSV export breaks on emoji");
    }

    #[tokio::test]
    async fn no_project_is_refused_before_git_or_gh() {
        let gh: Arc<dyn Gh> = Arc::new(Unreached);
        assert_eq!(
            find(None, WireStartKind::Issue, String::new(), gh).await,
            Err(NoPoints::Rejected("There is no such project.".into()))
        );
    }

    /// A `gh` that must not be run.
    struct Unreached;

    impl Gh for Unreached {
        fn locate(&self) -> Result<PathBuf, oneiric_process::ResolveError> {
            panic!("gh should not be looked for")
        }
        fn run(&self, _: Vec<String>) -> oneiric_github::Running {
            panic!("gh should not be run")
        }
    }
}
