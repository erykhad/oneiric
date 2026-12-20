//! Drafting a commit message for a thread (ADR 0016), or its branch's
//! pull request (ADR 0019): a query, answered to the one connection that
//! asked, never an event. The thread's working folder comes from the
//! engine's projection; what a commit there would hold, or what the
//! branch holds against the default branch, from the user's `git`
//! (`oneiric-git`); the text from a small model through the user's own
//! `claude` (`oneiric-provider-claude`).

use std::path::PathBuf;

use oneiric_core::WorkingFolder;
use oneiric_git::Git;
use oneiric_protocol::ServerMessage;
use oneiric_provider_claude::{BranchToDescribe, ChangesToDescribe, CommitDrafter, CommitMessage};

/// How much of the diff the model is shown: about 25,000 tokens, a
/// fraction of a cent on the small model. The summary of changed files is
/// always whole.
pub(crate) const DIFF_LIMIT: usize = 100_000;

/// Why there is no draft, as the reply says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoDraft {
    /// The request cannot be met: `rejected`.
    Rejected(String),
    /// Git or `claude` could not make one: `failed`.
    Failed(String),
}

/// The folder of the thread asked about (`None`: there is no such
/// thread), if it can be in a repository.
fn repository_dir(folder: Option<WorkingFolder>) -> Result<PathBuf, NoDraft> {
    match folder {
        None => Err(NoDraft::Rejected("There is no such thread.".into())),
        Some(WorkingFolder::Home) => Err(NoDraft::Rejected(
            "A thread in no project has no repository to commit to.".into(),
        )),
        Some(WorkingFolder::Project(root)) => Ok(PathBuf::from(root.as_str())),
        Some(WorkingFolder::Worktree(path)) => Ok(PathBuf::from(path)),
    }
}

/// Draft a commit message for what has changed in `folder`, the working
/// folder of the thread asked about (`None`: there is no such thread).
pub(crate) async fn draft(
    drafter: &dyn CommitDrafter,
    folder: Option<WorkingFolder>,
) -> Result<CommitMessage, NoDraft> {
    let dir = repository_dir(folder)?;
    let read_in = dir.clone();
    // Git blocks until it exits.
    let changes =
        tokio::task::spawn_blocking(move || Git::find()?.changes_to_describe(&read_in, DIFF_LIMIT))
            .await
            .map_err(|err| NoDraft::Failed(format!("reading the changes did not finish: {err}")))?
            .map_err(|err| NoDraft::Failed(err.to_string()))?;
    if changes.is_empty() {
        return Err(NoDraft::Rejected("There is nothing to commit.".into()));
    }
    let changes = ChangesToDescribe {
        stat: changes.stat,
        diff: changes.diff,
        truncated: changes.truncated,
        untracked: changes.untracked,
        recent_subjects: changes.recent_subjects,
    };
    drafter
        .draft(dir, changes)
        .await
        .map_err(|err| NoDraft::Failed(err.to_string()))
}

/// A pull request drafted for the branch checked out in `folder`, the
/// working folder of the thread asked about: its title (`subject`) and
/// description (`body`), with the branch it would merge into (the
/// repository's default branch).
pub(crate) async fn draft_pull_request(
    drafter: &dyn CommitDrafter,
    folder: Option<WorkingFolder>,
) -> Result<(String, CommitMessage), NoDraft> {
    let dir = repository_dir(folder)?;
    let read_in = dir.clone();
    let branch = tokio::task::spawn_blocking(move || {
        let git = Git::find()?;
        let Some(base) = git.default_branch(&read_in) else {
            return Ok(None);
        };
        git.branch_to_describe(&read_in, &base, DIFF_LIMIT)
            .map(Some)
    })
    .await
    .map_err(|err| NoDraft::Failed(format!("reading the branch did not finish: {err}")))?
    .map_err(|err| NoDraft::Failed(err.to_string()))?
    .ok_or_else(|| {
        NoDraft::Rejected("This repository has no default branch to open it against.".into())
    })?;
    if branch.is_empty() {
        return Err(NoDraft::Rejected(format!(
            "This branch has nothing that {} does not.",
            branch.base
        )));
    }
    let base = branch.base.clone();
    let branch = BranchToDescribe {
        base: branch.base,
        commits: branch.commits,
        stat: branch.stat,
        diff: branch.diff,
        truncated: branch.truncated,
        untracked: branch.untracked,
    };
    let drafted = drafter
        .draft_pull_request(dir, branch)
        .await
        .map_err(|err| NoDraft::Failed(err.to_string()))?;
    Ok((base, drafted))
}

/// The reply to `draft_pull_request` `request_id`.
pub(crate) fn pull_request_reply(
    request_id: u64,
    drafted: Result<(String, CommitMessage), NoDraft>,
) -> ServerMessage {
    match drafted {
        Ok((base, text)) => ServerMessage::PullRequestDraft {
            request_id,
            title: text.subject,
            base,
            body: text.body,
        },
        Err(NoDraft::Rejected(reason)) => ServerMessage::Rejected { request_id, reason },
        Err(NoDraft::Failed(reason)) => ServerMessage::Failed { request_id, reason },
    }
}

/// The reply to request `request_id`.
pub(crate) fn reply(request_id: u64, drafted: Result<CommitMessage, NoDraft>) -> ServerMessage {
    match drafted {
        Ok(message) => ServerMessage::CommitMessageDraft {
            request_id,
            subject: message.subject,
            body: message.body,
        },
        Err(NoDraft::Rejected(reason)) => ServerMessage::Rejected { request_id, reason },
        Err(NoDraft::Failed(reason)) => ServerMessage::Failed { request_id, reason },
    }
}

#[cfg(test)]
mod tests {
    use oneiric_provider_claude::{DraftError, Drafting};

    use super::BranchToDescribe;

    use super::*;

    /// A drafter that must not be reached.
    struct Unreached;

    impl CommitDrafter for Unreached {
        fn draft(&self, _: PathBuf, _: ChangesToDescribe) -> Drafting {
            panic!("no draft should be asked for")
        }

        fn draft_pull_request(&self, _: PathBuf, _: BranchToDescribe) -> Drafting {
            panic!("no draft should be asked for")
        }
    }

    /// A drafter that fails as a signed-out `claude` does.
    struct SignedOut;

    impl CommitDrafter for SignedOut {
        fn draft(&self, _: PathBuf, _: ChangesToDescribe) -> Drafting {
            Box::pin(async { Err(DraftError::NotLoggedIn("Not logged in".into())) })
        }

        fn draft_pull_request(&self, _: PathBuf, _: BranchToDescribe) -> Drafting {
            Box::pin(async { Err(DraftError::NotLoggedIn("Not logged in".into())) })
        }
    }

    #[tokio::test]
    async fn a_missing_or_projectless_thread_is_refused_before_git_or_claude() {
        assert_eq!(
            draft(&Unreached, None).await,
            Err(NoDraft::Rejected("There is no such thread.".into()))
        );
        assert!(matches!(
            draft(&Unreached, Some(WorkingFolder::Home)).await,
            Err(NoDraft::Rejected(reason)) if reason.contains("no project")
        ));
    }

    #[tokio::test]
    async fn a_pull_request_draft_needs_a_branch_with_something_of_its_own() {
        assert_eq!(
            draft_pull_request(&Unreached, None).await,
            Err(NoDraft::Rejected("There is no such thread.".into()))
        );
        let repo = tempfile::tempdir().unwrap();
        let git = oneiric_process::resolve_program("git").unwrap();
        let run = |args: &[&str]| {
            let ran = oneiric_process::Spawn::background(&git)
                .current_dir(repo.path())
                .args(args.iter().copied())
                .run()
                .unwrap();
            assert!(ran.success(), "{ran:?}");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "T"]);
        std::fs::write(repo.path().join("a.txt"), "a").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "first"]);
        run(&["switch", "-q", "-c", "eng-1"]);
        let folder = WorkingFolder::Worktree(repo.path().to_str().unwrap().to_owned());
        assert_eq!(
            draft_pull_request(&Unreached, Some(folder.clone())).await,
            Err(NoDraft::Rejected(
                "This branch has nothing that main does not.".into()
            ))
        );
        std::fs::write(repo.path().join("b.txt"), "b").unwrap();
        let drafted = draft_pull_request(&SignedOut, Some(folder)).await;
        assert!(
            matches!(&drafted, Err(NoDraft::Failed(reason)) if reason.contains("not signed in")),
            "{drafted:?}"
        );
        assert!(matches!(
            pull_request_reply(
                2,
                Ok((
                    "main".into(),
                    CommitMessage {
                        subject: "T".into(),
                        body: "B".into()
                    }
                ))
            ),
            ServerMessage::PullRequestDraft { request_id: 2, ref title, ref base, ref body }
                if title == "T" && base == "main" && body == "B"
        ));
    }

    #[tokio::test]
    async fn a_folder_that_is_not_a_repository_fails_with_what_git_said() {
        let plain = tempfile::tempdir().unwrap();
        let folder = WorkingFolder::Worktree(plain.path().to_str().unwrap().to_owned());
        let drafted = draft(&Unreached, Some(folder)).await;
        assert!(
            matches!(&drafted, Err(NoDraft::Failed(reason)) if reason.contains("not a git repository")),
            "{drafted:?}"
        );
    }

    #[test]
    fn each_outcome_has_its_reply() {
        let drafted = Ok(CommitMessage {
            subject: "Add x".into(),
            body: "Why.".into(),
        });
        assert_eq!(
            reply(3, drafted),
            ServerMessage::CommitMessageDraft {
                request_id: 3,
                subject: "Add x".into(),
                body: "Why.".into(),
            }
        );
        assert_eq!(
            reply(3, Err(NoDraft::Rejected("no".into()))),
            ServerMessage::Rejected {
                request_id: 3,
                reason: "no".into()
            }
        );
        assert_eq!(
            reply(3, Err(NoDraft::Failed("broke".into()))),
            ServerMessage::Failed {
                request_id: 3,
                reason: "broke".into()
            }
        );
    }

    #[tokio::test]
    async fn claudes_failure_is_a_failed_draft_saying_why() {
        let repo = tempfile::tempdir().unwrap();
        let git = oneiric_process::resolve_program("git").unwrap();
        let ran = oneiric_process::Spawn::background(git)
            .current_dir(repo.path())
            .args(["init", "-q"])
            .run()
            .unwrap();
        assert!(ran.success());
        std::fs::write(repo.path().join("new.txt"), "x").unwrap();
        let folder = WorkingFolder::Worktree(repo.path().to_str().unwrap().to_owned());
        let drafted = draft(&SignedOut, Some(folder)).await;
        assert!(
            matches!(&drafted, Err(NoDraft::Failed(reason)) if reason.contains("not signed in")),
            "{drafted:?}"
        );
    }
}
