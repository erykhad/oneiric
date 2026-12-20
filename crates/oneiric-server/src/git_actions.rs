//! Running what the git button asks for ([`Effect::RunGitAction`], ADR
//! 0017) in a thread's working folder, through the user's `git`: moving
//! the changes to a branch of the thread's own, committing every change
//! with the message given or one a small model drafts (ADR 0016),
//! pushing and pulling; and, through the user's `gh` (ADR 0019), opening
//! the branch's pull request, having GitHub update its branch (then
//! pulling it), and merging it. Each step done is reported as it ends,
//! and the action's end with why it stopped, if it did. Once an action
//! that went to GitHub ends, the pull request monitor reads GitHub again,
//! so the button shows the new state at once.
//!
//! [`Effect::RunGitAction`]: oneiric_core::Effect::RunGitAction

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use oneiric_core::{
    Command, GitAction, GitStep, MergeMethod, PullRequestText, ThreadId, UpdateMethod,
    WorkingFolder,
};
use oneiric_engine::EffectContext;
use oneiric_git::{Git, GitError};
use oneiric_github::{Head, NewPullRequest, PrState, PullRequest};
use oneiric_provider_claude::CommitDrafter;

use crate::GithubServices;
use crate::commit::{self, NoDraft};

/// How many times, a second apart, the branch is fetched after GitHub
/// updated it, until the update shows: GitHub usually has it at once.
const UPDATE_FETCHES: u32 = 10;

/// What one git action needs.
pub(crate) struct GitRequest {
    pub(crate) thread_id: ThreadId,
    pub(crate) folder: WorkingFolder,
    pub(crate) action: GitAction,
    pub(crate) message: Option<String>,
    pub(crate) new_branch: Option<String>,
    pub(crate) pull_request: Option<PullRequestText>,
}

/// Run `request`, reporting each step done through `ctx`, and return the
/// command that ends it.
pub(crate) async fn run(
    request: GitRequest,
    drafter: Arc<dyn CommitDrafter>,
    github: GithubServices,
    ctx: EffectContext,
) -> Command {
    let thread_id = request.thread_id;
    let uses_github = request.action.uses_github();
    let failure = steps(request, drafter.as_ref(), &github, &ctx).await.err();
    if let Some(message) = &failure {
        tracing::info!(%thread_id, %message, "a git action stopped");
    }
    if uses_github {
        // Whether it got all the way or not, GitHub may have changed.
        github.refresh.ask();
    }
    Command::EndGitAction { thread_id, failure }
}

async fn steps(
    request: GitRequest,
    drafter: &dyn CommitDrafter,
    github: &GithubServices,
    ctx: &EffectContext,
) -> Result<(), String> {
    let dir = match &request.folder {
        WorkingFolder::Project(root) => PathBuf::from(root.as_str()),
        WorkingFolder::Worktree(path) => PathBuf::from(path),
        WorkingFolder::Home => return Err("A thread in no project has no repository.".into()),
    };
    let report = |step: GitStep| async {
        ctx.report(Command::RecordGitStep {
            thread_id: request.thread_id,
            step,
        })
        .await
        .map(drop)
        .map_err(|err| format!("the engine stopped: {err}"))
    };
    let action = request.action;
    if let Some(branch) = request.new_branch.clone() {
        let made = branch.clone();
        blocking(dir.clone(), move |git, dir| git.create_branch(dir, &made)).await?;
        report(GitStep::BranchCreated { branch }).await?;
    }
    if action.commits() {
        let message = match request.message.clone() {
            Some(message) => message,
            None => drafted(drafter, &request.folder).await?,
        };
        let commit = blocking(dir.clone(), move |git, dir| git.commit_all(dir, &message)).await?;
        report(GitStep::Committed {
            sha: commit.sha,
            subject: commit.subject,
        })
        .await?;
    }
    if action.pushes() {
        let pushed = blocking(dir.clone(), |git, dir| git.push(dir)).await?;
        report(GitStep::Pushed {
            remote: pushed.remote,
            branch: pushed.branch,
        })
        .await?;
    }
    match action {
        GitAction::Pull => {
            let commits = blocking(dir, |git, dir| git.pull(dir)).await?;
            report(GitStep::Pulled { commits }).await?;
        }
        GitAction::OpenPullRequest
        | GitAction::PushAndOpenPullRequest
        | GitAction::CommitPushAndOpenPullRequest => {
            let text = request
                .pull_request
                .clone()
                .ok_or("A pull request needs a title.")?;
            report(open_pull_request(github, &dir, text).await?).await?;
        }
        GitAction::UpdateBranch(method) => {
            let (head, pull) = open_pull_request_of(github, &dir).await?;
            let before = blocking(dir.clone(), |git, dir| Ok(git.upstream_head(dir))).await?;
            let update = match method {
                UpdateMethod::Rebase => oneiric_github::Update::Rebase,
                UpdateMethod::Merge => oneiric_github::Update::Merge,
            };
            oneiric_github::pull_request::update_branch(
                github.gh.as_ref(),
                &head.repo,
                pull.number,
                update,
            )
            .await
            .map_err(|err| err.to_string())?;
            report(GitStep::BranchUpdated {
                number: pull.number,
                method,
            })
            .await?;
            // GitHub rewrote the branch there; bring it here once it shows.
            for _ in 0..UPDATE_FETCHES {
                let now = blocking(dir.clone(), |git, dir| git.fetch_upstream(dir)).await?;
                if before.as_ref() != Some(&now) {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            let commits = blocking(dir, |git, dir| git.pull_rewritten(dir)).await?;
            report(GitStep::Pulled { commits }).await?;
        }
        GitAction::MergePullRequest(method) => {
            let (head, pull) = open_pull_request_of(github, &dir).await?;
            let how = match method {
                MergeMethod::Squash => oneiric_github::Merge::Squash,
                MergeMethod::Merge => oneiric_github::Merge::MergeCommit,
                MergeMethod::Rebase => oneiric_github::Merge::Rebase,
            };
            oneiric_github::pull_request::merge(github.gh.as_ref(), &head.repo, pull.number, how)
                .await
                .map_err(|err| err.to_string())?;
            report(GitStep::PullRequestMerged {
                number: pull.number,
                method,
            })
            .await?;
        }
        GitAction::Commit | GitAction::CommitAndPush | GitAction::Push => {}
    }
    Ok(())
}

/// Open the pull request of the branch checked out in `dir` with `text`,
/// into the repository's default branch; if it has one open already, say
/// so instead (nothing is opened twice).
async fn open_pull_request(
    github: &GithubServices,
    dir: &Path,
    text: PullRequestText,
) -> Result<GitStep, String> {
    let (head, existing) = pull_request_of(github, dir).await?;
    if let Some(open) = existing.filter(is_open) {
        return Ok(GitStep::PullRequestFound {
            number: open.number,
            url: open.url,
        });
    }
    let (base, pushed) = blocking(dir.to_owned(), |git, dir| {
        Ok((git.default_branch(dir), git.upstream_head(dir).is_some()))
    })
    .await?;
    if !pushed {
        return Err(format!(
            "{} is not pushed yet: push it, then open its pull request.",
            head.branch
        ));
    }
    let pull = NewPullRequest {
        head: head.branch,
        base,
        title: text.title,
        body: text.body,
        draft: text.draft,
    };
    let opened = oneiric_github::pull_request::create(github.gh.as_ref(), &head.repo, &pull)
        .await
        .map_err(|err| err.to_string())?;
    Ok(GitStep::PullRequestOpened {
        number: opened.number,
        url: opened.url,
    })
}

/// The branch in `dir` and its open pull request, which updating and
/// merging need.
async fn open_pull_request_of(
    github: &GithubServices,
    dir: &Path,
) -> Result<(Head, PullRequest), String> {
    let (head, pull) = pull_request_of(github, dir).await?;
    match pull.filter(is_open) {
        Some(pull) => Ok((head, pull)),
        None => Err(format!("{} has no open pull request.", head.branch)),
    }
}

/// The GitHub branch the branch in `dir` is pushed to, and its pull
/// request as GitHub says now: one query of one point, the monitor's
/// own (ADR 0018), so the action never works from what a client last saw.
async fn pull_request_of(
    github: &GithubServices,
    dir: &Path,
) -> Result<(Head, Option<PullRequest>), String> {
    let head = blocking(dir.to_owned(), |git, dir| {
        Ok(crate::github::head_of(git, dir))
    })
    .await?
    .ok_or("This branch is not pushed to a repository on github.com.")?;
    let found = oneiric_github::pull_requests(github.gh.as_ref(), std::slice::from_ref(&head))
        .await
        .map_err(|err| match err {
            oneiric_github::QueryError::Run(oneiric_github::RunError::NotFound(_)) => {
                oneiric_github::PrError::NotInstalled.to_string()
            }
            other if other.to_string().contains("gh auth login") => {
                oneiric_github::PrError::SignedOut.to_string()
            }
            other => format!("GitHub could not be asked about the pull request: {other}"),
        })?;
    Ok((head, found.into_iter().next().flatten()))
}

fn is_open(pull: &PullRequest) -> bool {
    matches!(pull.state, PrState::Open | PrState::Draft)
}

/// A message for everything changed in `folder`, from the drafter.
async fn drafted(drafter: &dyn CommitDrafter, folder: &WorkingFolder) -> Result<String, String> {
    match commit::draft(drafter, Some(folder.clone())).await {
        Ok(message) if message.body.is_empty() => Ok(message.subject),
        Ok(message) => Ok(format!("{}\n\n{}", message.subject, message.body)),
        Err(NoDraft::Rejected(reason) | NoDraft::Failed(reason)) => Err(reason),
    }
}

/// Run `work` with the user's git in `dir`, off the async runtime.
async fn blocking<T: Send + 'static>(
    dir: PathBuf,
    work: impl FnOnce(&Git, &Path) -> Result<T, GitError> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(move || {
        let git = Git::find()?;
        work(&git, &dir)
    })
    .await
    .map_err(|err| format!("git did not finish: {err}"))?
    .map_err(|err| err.to_string())
}
