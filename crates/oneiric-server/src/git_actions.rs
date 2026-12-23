//! Running what the git button asks for ([`Effect::RunGitAction`], ADR
//! 0017) in a thread's working folder, through the user's `git`: moving
//! the changes to a branch of the thread's own, committing what is staged
//! (every tracked change when nothing is) with the message given or one
//! a small model drafts (ADR 0016),
//! pushing, pulling, fetching, undoing the last commit, and putting back
//! the files a turn changed (ADR 0025). Each step done is reported as it
//! ends, and the action's end with why it stopped, if it did.

use std::path::PathBuf;
use std::sync::Arc;

use oneiric_core::{Command, GitAction, GitStep, ThreadId, WorkingFolder};
use oneiric_engine::EffectContext;
use oneiric_git::{Git, GitError};
use oneiric_provider_claude::CommitDrafter;

use crate::Repositories;
use crate::commit::{self, NoDraft};
use crate::git_status::dir_of;

/// What one git action needs.
pub(crate) struct GitRequest {
    pub(crate) thread_id: ThreadId,
    pub(crate) folder: WorkingFolder,
    pub(crate) action: GitAction,
    pub(crate) message: Option<String>,
    pub(crate) new_branch: Option<String>,
}

/// Run `request`, keeping background fetches out of its repository among
/// `repositories`, reporting each step done through `ctx`, and return the
/// command that ends it.
pub(crate) async fn run(
    request: GitRequest,
    drafter: Arc<dyn CommitDrafter>,
    repositories: Repositories,
    ctx: EffectContext,
) -> Command {
    let thread_id = request.thread_id;
    let _working = match dir_of(&request.folder) {
        Some(dir) => repositories.work_in(&dir).await,
        None => None,
    };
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
    let Some(dir) = dir_of(&request.folder) else {
        return Err("A thread in no project has no repository.".into());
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
        let commit = blocking(dir.clone(), move |git, dir| git.commit(dir, &message)).await?;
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
        GitAction::Fetch => {
            let remote = blocking(dir, |git, dir| git.fetch(dir)).await?;
            report(GitStep::Fetched { remote }).await?;
        }
        GitAction::Uncommit => {
            let undone = blocking(dir, |git, dir| git.uncommit(dir)).await?;
            report(GitStep::Uncommitted {
                sha: undone.sha,
                subject: undone.subject,
            })
            .await?;
        }
        GitAction::UndoTurn { turn } => {
            let thread = request.thread_id.get();
            let files = blocking(dir, move |git, dir| git.undo_turn(dir, thread, turn)).await?;
            report(GitStep::TurnUndone { files }).await?;
        }
        GitAction::Commit => {}
    }
    Ok(())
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
