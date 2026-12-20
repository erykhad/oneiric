//! Running what the git button asks for ([`Effect::RunGitAction`], ADR
//! 0017) in a thread's working folder, through the user's `git`: moving
//! the changes to a branch of the thread's own, committing every change
//! with the message given or one a small model drafts (ADR 0016),
//! pushing and pulling; and merging the thread's branch into the default
//! branch locally (ADR 0018). Each step done is reported as it ends, and
//! the action's end with why it stopped, if it did.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use oneiric_core::{
    Command, GitAction, GitStep, MergeOptions, MergeStrategy, ThreadId, WorkingFolder,
};
use oneiric_engine::EffectContext;
use oneiric_git::{Git, GitError};
use oneiric_provider_claude::CommitDrafter;

use crate::commit::{self, NoDraft};

/// What one git action needs.
pub(crate) struct GitRequest {
    pub(crate) thread_id: ThreadId,
    pub(crate) folder: WorkingFolder,
    pub(crate) action: GitAction,
    pub(crate) message: Option<String>,
    pub(crate) new_branch: Option<String>,
    /// The daemon's worktrees folder: the only place a merge removes a
    /// worktree from.
    pub(crate) worktrees: PathBuf,
}

/// Run `request`, reporting each step done through `ctx`, and return the
/// command that ends it.
pub(crate) async fn run(
    request: GitRequest,
    drafter: Arc<dyn CommitDrafter>,
    ctx: EffectContext,
) -> Command {
    let thread_id = request.thread_id;
    let failure = steps(request, drafter.as_ref(), &ctx).await.err();
    if let Some(message) = &failure {
        tracing::info!(%thread_id, %message, "a git action stopped");
    }
    Command::EndGitAction { thread_id, failure }
}

async fn steps(
    request: GitRequest,
    drafter: &dyn CommitDrafter,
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
    if let Some(branch) = request.new_branch.clone() {
        let made = branch.clone();
        blocking(dir.clone(), move |git, dir| git.create_branch(dir, &made)).await?;
        report(GitStep::BranchCreated { branch }).await?;
    }
    if request.action.commits() {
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
    match request.action {
        GitAction::CommitAndPush | GitAction::Push => {
            let pushed = blocking(dir, |git, dir| git.push(dir)).await?;
            report(GitStep::Pushed {
                remote: pushed.remote,
                branch: pushed.branch,
            })
            .await?;
        }
        GitAction::Pull => {
            let commits = blocking(dir, |git, dir| git.pull(dir)).await?;
            report(GitStep::Pulled { commits }).await?;
        }
        GitAction::Merge(merge) => {
            merged(&request, merge, dir, drafter, &report).await?;
        }
        GitAction::Commit => {}
    }
    Ok(())
}

/// Merge the thread's branch, in its worktree `dir`, into the default
/// branch; then push that, and remove the worktree, if asked.
async fn merged<F, R>(
    request: &GitRequest,
    merge: MergeOptions,
    dir: PathBuf,
    drafter: &dyn CommitDrafter,
    report: &F,
) -> Result<(), String>
where
    F: Fn(GitStep) -> R,
    R: Future<Output = Result<(), String>>,
{
    if !matches!(request.folder, WorkingFolder::Worktree(_)) {
        return Err("Only a thread in a worktree of its own merges its branch.".into());
    }
    let into = blocking(dir.clone(), |git, dir| {
        git.default_branch(dir).ok_or_else(|| {
            GitError::Failed("This repository has no default branch to merge into.".into())
        })
    })
    .await?;
    let message = match (merge.strategy, request.message.clone()) {
        (MergeStrategy::Rebase, _) => None,
        (_, Some(message)) => Some(message),
        (MergeStrategy::Squash, None) => {
            Some(commit::draft_merge(drafter, dir.clone(), into.clone()).await?)
        }
        // Git's own "Merge branch '…'".
        (MergeStrategy::MergeCommit, None) => None,
    };
    let strategy = match merge.strategy {
        MergeStrategy::Squash => oneiric_git::MergeStrategy::Squash,
        MergeStrategy::Rebase => oneiric_git::MergeStrategy::Rebase,
        MergeStrategy::MergeCommit => oneiric_git::MergeStrategy::MergeCommit,
    };
    let target = into.clone();
    let done = blocking(dir.clone(), move |git, dir| {
        git.merge_into(dir, &target, strategy, message.as_deref())
    })
    .await?;
    report(GitStep::Merged {
        into: done.into,
        sha: done.sha,
        commits: done.commits,
    })
    .await?;
    if merge.push {
        let target = into.clone();
        let pushed = blocking(dir.clone(), move |git, dir| git.push_branch(dir, &target)).await?;
        report(GitStep::Pushed {
            remote: pushed.remote,
            branch: pushed.branch,
        })
        .await?;
    }
    if merge.remove_worktree {
        remove_worktree(&request.worktrees, dir).await?;
        report(GitStep::WorktreeRemoved).await?;
    }
    Ok(())
}

/// Remove the worktree at `dir`, which must be in the daemon's worktrees
/// folder, keeping its branch.
async fn remove_worktree(worktrees: &Path, dir: PathBuf) -> Result<(), String> {
    if !crate::worktrees::within(worktrees, &dir) {
        return Err(format!(
            "{} is not in the worktrees folder, so it is left as it is.",
            dir.display()
        ));
    }
    tokio::task::spawn_blocking(move || {
        let git = Git::find().map_err(|err| err.to_string())?;
        let repo = git.main_worktree(&dir).map_err(|err| err.to_string())?;
        crate::worktrees::remove_folder(&git, &repo, &dir)
    })
    .await
    .map_err(|err| format!("removing the worktree did not finish: {err}"))?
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
    work: impl FnOnce(&Git, &std::path::Path) -> Result<T, GitError> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(move || {
        let git = Git::find()?;
        work(&git, &dir)
    })
    .await
    .map_err(|err| format!("git did not finish: {err}"))?
    .map_err(|err| err.to_string())
}
