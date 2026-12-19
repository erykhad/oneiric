//! The daemon's executor: [`DaemonExecutor`] runs [`Effect::CreateWorktree`]
//! itself, through the user's `git` (`oneiric-git`), and hands every other
//! effect, a thread's turns, to the Claude provider's executor.
//!
//! A thread's worktree goes in the daemon's worktrees folder (the state
//! directory's `worktrees`), outside every repository, at
//! `<project folder name>/thread-<id>`: thread ids are never used twice,
//! so two projects whose folders share a name never collide (ADR 0014).

use std::path::{Path, PathBuf};

use oneiric_core::{Command, Effect, ProjectRoot, ThreadId};
use oneiric_engine::{EffectContext, EffectFuture, Executor, NoExecutor};
use oneiric_git::Git;

use crate::ClaudeExecutor;

/// Runs the daemon's effects: worktrees here, turns on Claude's executor
/// (or, with none, reported interrupted, as [`NoExecutor`] does).
#[derive(Clone)]
pub struct DaemonExecutor {
    claude: Option<ClaudeExecutor>,
    worktrees: PathBuf,
}

impl DaemonExecutor {
    /// An executor that puts threads' worktrees under `worktrees` (an
    /// absolute path) and runs turns on `claude`.
    pub fn new(claude: Option<ClaudeExecutor>, worktrees: PathBuf) -> Self {
        Self { claude, worktrees }
    }

    /// What threads' turns stream as they run (nothing, with no Claude).
    pub fn streaming(&self) -> crate::StreamingFeed {
        self.claude
            .as_ref()
            .map(ClaudeExecutor::streaming)
            .unwrap_or_default()
    }
}

impl Executor for DaemonExecutor {
    fn run(&self, effect: &Effect, ctx: EffectContext) -> EffectFuture {
        match (effect, &self.claude) {
            (
                Effect::CreateWorktree {
                    thread_id,
                    repo,
                    branch,
                },
                _,
            ) => {
                let path = worktree_path(&self.worktrees, repo, *thread_id);
                let repo = PathBuf::from(repo.as_str());
                let branch = branch.clone();
                let thread_id = *thread_id;
                Box::pin(async move {
                    let made = tokio::task::spawn_blocking(move || {
                        create(&repo, &path, &branch).map(|()| path)
                    })
                    .await;
                    Some(match made {
                        Ok(Ok(path)) => Command::RecordWorktree {
                            thread_id,
                            path: path.to_string_lossy().into_owned(),
                        },
                        Ok(Err(message)) => Command::FailWorktree { thread_id, message },
                        Err(panicked) => Command::FailWorktree {
                            thread_id,
                            message: format!("making the worktree failed: {panicked}"),
                        },
                    })
                })
            }
            (_, Some(claude)) => claude.run(effect, ctx),
            (_, None) => NoExecutor.run(effect, ctx),
        }
    }
}

/// Where thread `thread_id`'s worktree of `repo` goes under `worktrees`.
fn worktree_path(worktrees: &Path, repo: &ProjectRoot, thread_id: ThreadId) -> PathBuf {
    let project = Path::new(repo.as_str())
        .file_name()
        .map_or_else(|| "project".into(), |name| name.to_string_lossy());
    worktrees
        .join(project.as_ref())
        .join(format!("thread-{}", thread_id.get()))
}

/// Make the worktree, or say why it could not be made, for the thread.
fn create(repo: &Path, path: &Path, branch: &str) -> Result<(), String> {
    let git = Git::find().map_err(|err| err.to_string())?;
    git.add_worktree(repo, path, branch).map_err(|err| {
        tracing::warn!(repo = %repo.display(), %err, "could not make a worktree");
        err.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_goes_under_its_projects_folder_name_and_thread() {
        let root = ProjectRoot::from_stored(if cfg!(windows) {
            "C:\\work\\app".into()
        } else {
            "/work/app".into()
        });
        assert_eq!(
            worktree_path(Path::new("wt"), &root, ThreadId::new(7)),
            Path::new("wt").join("app").join("thread-7")
        );
    }
}
