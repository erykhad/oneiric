//! What a thread's worktree starts from (ADR 0022): making it there, in
//! the worktree effect, reading the issue a thread starts from, and listing what a client may pick.
//!
//! Making it: a new branch from the current commit, or from `origin`'s
//! default branch after fetching `origin` (the last fetched one if the
//! fetch fails, offline say; the fallback the settings give if `origin`
//! cannot say which it is; the current commit with no `origin`); an
//! existing branch, fetched from `origin` first when it has one; or a pull
//! request's head, fetched from `origin` and checked out tracking it. For
//! an issue whose text was asked for, the issue is read through the
//! user's `gh` and becomes the thread's first message.
//!
//! Listing, for `find_start_points`: branches from git, open pull
//! requests and issues of the project's `origin` on GitHub through `gh`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use oneiric_core::{IssueRef, ProjectRoot, StartFrom};
use oneiric_git::{Checkout, Git, ORIGIN};
use oneiric_github::{Gh, IssueText, Repo};
use oneiric_protocol::ServerMessage;
use oneiric_protocol::start::{WireBranchCommit, WireStartKind, WireStartPoint};

/// The most start points one `find_start_points` lists.
pub(crate) const MAX_START_POINTS: usize = 20;

/// What goes before the first message of a thread whose worktree of `repo`
/// starts from `start`: the issue, when `start` asks for it.
pub(crate) async fn seed(repo: &Path, start: &StartFrom, gh: &dyn Gh) -> Option<String> {
    let StartFrom::Issue {
        number,
        title,
        seed: true,
        ..
    } = start
    else {
        return None;
    };
    let issue = IssueRef {
        number: *number,
        title: title.clone(),
    };
    Some(issue_text(repo, &issue, gh).await)
}

/// What goes before the first message of a thread that starts from
/// `issue` of the repository at `repo`: the issue as `gh` reads it, or
/// only its name if it cannot.
pub(crate) async fn issue_text(repo: &Path, issue: &IssueRef, gh: &dyn Gh) -> String {
    let read = async {
        let git = Git::find().map_err(|err| err.to_string())?;
        let on_github = github_repo(&git, repo).await?;
        oneiric_github::issue(gh, &on_github, issue.number)
            .await
            .map_err(|err| err.to_string())
    };
    match read.await {
        Ok(issue) => issue_seed(&issue),
        // The thread is there all the same: the first message names the
        // issue, and the agent can read it itself.
        Err(err) => {
            tracing::warn!(number = issue.number, %err, "could not read the issue for a first message");
            issue.named()
        }
    }
}

/// Check out `start` in a new worktree of `repo` at `path` on `branch`; git
/// blocks until it exits. `fallback` is [`Git::default_branch`]'s.
pub(crate) fn check_out(
    git: &Git,
    repo: &Path,
    path: &Path,
    branch: &str,
    start: &StartFrom,
    fallback: &str,
) -> Result<(), oneiric_git::GitError> {
    match start {
        // The thread's own branch, named by its number: one there already
        // is what an earlier attempt left, wherever HEAD has gone since.
        StartFrom::CurrentCommit
        | StartFrom::Commit { .. }
        | StartFrom::DefaultBranch
        | StartFrom::BaseBranch { .. }
            if git.has_branch(repo, branch)? =>
        {
            git.add_worktree(repo, path, Checkout::Existing { branch })
        }
        StartFrom::CurrentCommit => git.add_worktree(
            repo,
            path,
            Checkout::NewBranch {
                branch,
                from: "HEAD",
            },
        ),
        StartFrom::Commit { id } => {
            git.add_worktree(repo, path, Checkout::NewBranch { branch, from: id })
        }
        StartFrom::DefaultBranch | StartFrom::BaseBranch { .. } | StartFrom::Issue { .. } => {
            let from = match start {
                StartFrom::BaseBranch { name }
                | StartFrom::Issue {
                    base: Some(name), ..
                } => base_start(git, repo, name.trim())?,
                _ => default_start(git, repo, fallback)?,
            };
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
/// `origin`, or one nothing was pushed to yet. If `origin/HEAD` names none
/// `origin` is asked, which makes it name one from then on; if it cannot
/// say, it is the default branch every other place has.
fn default_start(git: &Git, repo: &Path, fallback: &str) -> Result<String, oneiric_git::GitError> {
    if !git.has_origin(repo)? {
        return Ok("HEAD".to_owned());
    }
    if let Err(err) = git.fetch_origin(repo) {
        tracing::warn!(repo = %repo.display(), %err, "could not fetch origin; branching from what was last fetched");
    }
    // Nothing was pushed to it yet: as with none.
    if !git.origin_has_branches(repo)? {
        return Ok("HEAD".to_owned());
    }
    git.find_origin_default(repo).or_else(|err| {
        tracing::warn!(repo = %repo.display(), %err, "origin's default branch is not known");
        git.default_start(repo, fallback).ok_or_else(|| {
            oneiric_git::GitError::Failed(format!(
                "{ORIGIN}'s default branch is not known; pick a base branch. {err}"
            ))
        })
    })
}

/// Where [`default_start`] will start, in the words a client shows, as far
/// as is known without asking `origin`: its default branch, or what is
/// checked out with no `origin`.
fn default_base(git: &Git, repo: &Path, fallback: &str) -> Option<String> {
    match git.has_origin(repo) {
        Ok(true) => {
            let start = git.default_start(repo, fallback)?;
            let name = start.strip_prefix("refs/heads/").unwrap_or(&start);
            Some(name.to_owned())
        }
        Ok(false) => git.current(repo),
        Err(_) => None,
    }
}

/// Where a new branch from the branch `base` starts: `origin`'s latest,
/// unless the local one has commits of its own.
fn base_start(git: &Git, repo: &Path, base: &str) -> Result<String, oneiric_git::GitError> {
    if git.has_origin(repo)?
        && let Err(err) = git.fetch_origin_branch(repo, base)
    {
        // Offline, or a branch only this machine has.
        tracing::info!(base, %err, "could not fetch the base branch; using it as it is here");
    }
    git.base_start(repo, base)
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
pub(crate) async fn github_repo(git: &Git, repo: &Path) -> Result<Repo, String> {
    let (git, folder) = (git.clone(), repo.to_owned());
    let url = tokio::task::spawn_blocking(move || git.remote_url(&folder, ORIGIN))
        .await
        .map_err(|err| format!("reading origin did not finish: {err}"))?
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("This project has no {ORIGIN} remote."))?;
    Repo::from_remote_url(&url).ok_or_else(|| format!("This project's {ORIGIN} is not on GitHub."))
}

/// What a project can start from, as the reply says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Points {
    base: Option<String>,
    points: Vec<WireStartPoint>,
    no_repository: bool,
}

impl Points {
    const NO_REPOSITORY: Self = Self {
        base: None,
        points: Vec::new(),
        no_repository: true,
    };
}

/// Why there are no start points, as the reply says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoPoints {
    Rejected(String),
    Failed(String),
}

/// What project folder `root` (`None`: there is no such project) can
/// start from, of `kind`, matching `query`; with where a new branch
/// starts, if known without asking `origin`. Without a repository (or
/// git) there is nothing to start from. `fallback` is
/// [`Git::default_branch`]'s.
pub(crate) async fn find(
    root: Option<ProjectRoot>,
    kind: WireStartKind,
    query: String,
    fallback: String,
    gh: Arc<dyn Gh>,
) -> Result<Points, NoPoints> {
    let root = root.ok_or_else(|| NoPoints::Rejected("There is no such project.".into()))?;
    let repo = PathBuf::from(root.as_str());
    let Ok(git) = Git::find() else {
        return Ok(Points::NO_REPOSITORY);
    };
    let is_repository = {
        let (git, repo) = (git.clone(), repo.clone());
        tokio::task::spawn_blocking(move || git.is_repository(&repo))
            .await
            .map_err(|err| NoPoints::Failed(format!("asking git did not finish: {err}")))?
            .map_err(|err| NoPoints::Failed(err.to_string()))?
    };
    if !is_repository {
        return Ok(Points::NO_REPOSITORY);
    }
    let base = {
        let (git, repo) = (git.clone(), repo.clone());
        tokio::task::spawn_blocking(move || default_base(&git, &repo, &fallback))
            .await
            .ok()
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
                    commit: branch.commit.map(|commit| WireBranchCommit {
                        author: commit.author,
                        committed_at_ms: commit.committed_at_ms,
                        subject: commit.subject,
                    }),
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
    Ok(Points {
        base,
        points,
        no_repository: false,
    })
}

/// The reply to request `request_id`.
pub(crate) fn reply(request_id: u64, found: Result<Points, NoPoints>) -> ServerMessage {
    match found {
        Ok(Points {
            base,
            points,
            no_repository,
        }) => ServerMessage::StartPoints {
            request_id,
            base,
            points,
            no_repository,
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
        let fallback = "main".to_owned();
        assert_eq!(
            find(None, WireStartKind::Issue, String::new(), fallback, gh).await,
            Err(NoPoints::Rejected("There is no such project.".into()))
        );
    }

    /// A `gh` that must not be run.
    struct Unreached;

    impl Gh for Unreached {
        fn locate(&self) -> Result<PathBuf, oneiric_process::ResolveError> {
            panic!("gh should not be looked for")
        }
        fn run_with_input(&self, _: Vec<String>, _: String) -> oneiric_github::Running {
            panic!("gh should not be run")
        }
    }
}
