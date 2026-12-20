//! Drafting a commit message for a thread (ADR 0016): a query, answered
//! to the one connection that asked, never an event. The thread's working
//! folder comes from the engine's projection; what a commit there would
//! hold from the user's `git` (`oneiric-git`); the message from a small
//! model through the user's own `claude` (`oneiric-provider-claude`).

use std::path::PathBuf;

use oneiric_core::WorkingFolder;
use oneiric_git::Git;
use oneiric_protocol::ServerMessage;
use oneiric_provider_claude::{ChangesToDescribe, CommitDrafter, CommitMessage};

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

/// Draft a commit message for what has changed in `folder`, the working
/// folder of the thread asked about (`None`: there is no such thread).
pub(crate) async fn draft(
    drafter: &dyn CommitDrafter,
    folder: Option<WorkingFolder>,
) -> Result<CommitMessage, NoDraft> {
    let dir = match folder {
        None => return Err(NoDraft::Rejected("There is no such thread.".into())),
        Some(WorkingFolder::Home) => {
            return Err(NoDraft::Rejected(
                "A thread in no project has no repository to commit to.".into(),
            ));
        }
        Some(WorkingFolder::Project(root)) => PathBuf::from(root.as_str()),
        Some(WorkingFolder::Worktree(path)) => PathBuf::from(path),
    };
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

/// Draft the message of a squash merging the branch checked out in `dir`
/// into `base` (ADR 0018), from what the branch brings and its own
/// commits' subjects.
pub(crate) async fn draft_merge(
    drafter: &dyn CommitDrafter,
    dir: PathBuf,
    base: String,
) -> Result<String, String> {
    let read_in = dir.clone();
    let changes = tokio::task::spawn_blocking(move || {
        Git::find()?.branch_changes_to_describe(&read_in, &base, DIFF_LIMIT)
    })
    .await
    .map_err(|err| format!("reading the branch did not finish: {err}"))?
    .map_err(|err| err.to_string())?;
    let changes = ChangesToDescribe {
        stat: changes.stat,
        diff: changes.diff,
        truncated: changes.truncated,
        untracked: changes.untracked,
        recent_subjects: changes.recent_subjects,
    };
    let message = drafter
        .draft(dir, changes)
        .await
        .map_err(|err| err.to_string())?;
    Ok(if message.body.is_empty() {
        message.subject
    } else {
        format!("{}\n\n{}", message.subject, message.body)
    })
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

    use super::*;

    /// A drafter that must not be reached.
    struct Unreached;

    impl CommitDrafter for Unreached {
        fn draft(&self, _: PathBuf, _: ChangesToDescribe) -> Drafting {
            panic!("no draft should be asked for")
        }
    }

    /// A drafter that fails as a signed-out `claude` does.
    struct SignedOut;

    impl CommitDrafter for SignedOut {
        fn draft(&self, _: PathBuf, _: ChangesToDescribe) -> Drafting {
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
