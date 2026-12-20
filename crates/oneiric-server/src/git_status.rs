//! Reading the git status of the thread a connection follows (ADR 0015).
//!
//! The status is observed, not recorded: it is read from the thread's
//! working folder ([`EngineHandle::working_folder`]: its worktree once
//! ready, else its project's root) through the user's `git`
//! (`oneiric-git`), off the async runtime, and sent to that connection
//! only. The connection asks for it when it starts following a thread,
//! when the thread's row changes while no turn runs (a turn ended, its
//! worktree became ready), when its worktree becomes ready mid-turn, and
//! when the client sends `refresh_git_status`; never on a timer.

use std::path::PathBuf;

use oneiric_core::{ThreadId, WorkingFolder};
use oneiric_engine::{EngineError, EngineHandle};
use oneiric_git::{ChangeKind, Git, GitError, RepoStatus, Status};
use oneiric_protocol::git::{
    WireChangeKind, WireChangedFile, WireCommit, WireGitStatus, WireRepoStatus, WireUpstream,
};

/// A status read for a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Read {
    pub thread_id: ThreadId,
    /// The folder it was read from.
    pub folder: WorkingFolder,
    pub status: WireGitStatus,
}

/// Read `thread_id`'s git status; `None` if the thread does not exist.
pub(crate) async fn read(
    engine: &EngineHandle,
    thread_id: ThreadId,
) -> Result<Option<Read>, EngineError> {
    let Some(folder) = engine.working_folder(thread_id).await? else {
        return Ok(None);
    };
    let dir = match &folder {
        WorkingFolder::Home => None,
        WorkingFolder::Project(root) => Some(PathBuf::from(root.as_str())),
        WorkingFolder::Worktree(path) => Some(PathBuf::from(path)),
    };
    let status = match dir {
        None => WireGitStatus::NoProject,
        Some(dir) => {
            let read = tokio::task::spawn_blocking(move || Git::find()?.status(&dir)).await;
            match read {
                Ok(read) => status(read),
                Err(panicked) => WireGitStatus::Unavailable {
                    message: format!("reading the git status failed: {panicked}"),
                },
            }
        }
    };
    Ok(Some(Read {
        thread_id,
        folder,
        status,
    }))
}

/// The message that sends `read` to the client.
pub(crate) fn message(read: Read) -> oneiric_protocol::ServerMessage {
    oneiric_protocol::ServerMessage::GitStatus {
        thread_id: oneiric_protocol::ThreadId::new(read.thread_id.get()),
        status: read.status,
    }
}

/// What `git status` found, for the wire.
fn status(read: Result<Status, GitError>) -> WireGitStatus {
    match read {
        Ok(Status::NotARepository) => WireGitStatus::NotARepository,
        Ok(Status::Repository(status)) => WireGitStatus::Repository(repo_status(status)),
        Err(err) => {
            tracing::debug!(%err, "could not read a git status");
            WireGitStatus::Unavailable {
                message: err.to_string(),
            }
        }
    }
}

fn repo_status(status: RepoStatus) -> WireRepoStatus {
    WireRepoStatus {
        branch: status.branch,
        upstream: status.upstream.map(|upstream| WireUpstream {
            name: upstream.name,
            ahead: upstream.ahead,
            behind: upstream.behind,
            gone: upstream.gone,
        }),
        files: status
            .files
            .into_iter()
            .map(|file| WireChangedFile {
                path: file.path,
                from: file.from,
                kind: match file.kind {
                    ChangeKind::Modified => WireChangeKind::Modified,
                    ChangeKind::Added => WireChangeKind::Added,
                    ChangeKind::Deleted => WireChangeKind::Deleted,
                    ChangeKind::Renamed => WireChangeKind::Renamed,
                    ChangeKind::Untracked => WireChangeKind::Untracked,
                    ChangeKind::Conflicted => WireChangeKind::Conflicted,
                },
                added: file.lines.map(|lines| lines.added),
                removed: file.lines.map(|lines| lines.removed),
            })
            .collect(),
        omitted: u32::try_from(status.omitted).unwrap_or(u32::MAX),
        default_branch: status.default_branch,
        has_remote: status.has_remote,
        last_commit: status.last_commit.map(|commit| WireCommit {
            sha: commit.sha,
            subject: commit.subject,
        }),
    }
}

/// Whether a thread whose row now says `thread` needs its git status read
/// again, the last read having been from `last` (if any): once no turn
/// runs (a turn ended, or something else changed while idle), or as soon
/// as its worktree is ready, even mid-turn, if it was last read elsewhere.
pub(crate) fn needs_read(thread: &oneiric_core::Thread, last: Option<&WorkingFolder>) -> bool {
    if thread.turn.is_none() {
        return true;
    }
    match &thread.worktree {
        Some(oneiric_core::Worktree {
            state: oneiric_core::WorktreeState::Ready { path },
            ..
        }) => last != Some(&WorkingFolder::Worktree(path.clone())),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use oneiric_git::{ChangedFile, LineCounts, Upstream};

    use super::*;

    #[test]
    fn a_repository_status_keeps_every_field() {
        let wire = status(Ok(Status::Repository(RepoStatus {
            branch: Some("main".into()),
            upstream: Some(Upstream {
                name: "origin/main".into(),
                ahead: 1,
                behind: 2,
                gone: false,
            }),
            files: vec![ChangedFile {
                path: "a.rs".into(),
                from: Some("b.rs".into()),
                kind: ChangeKind::Renamed,
                lines: Some(LineCounts {
                    added: 3,
                    removed: 4,
                }),
            }],
            omitted: 7,
            default_branch: None,
            has_remote: false,
            last_commit: Some(oneiric_git::Commit {
                sha: "abc1234".into(),
                subject: "Add x".into(),
            }),
        })));
        assert_eq!(
            wire,
            WireGitStatus::Repository(WireRepoStatus {
                branch: Some("main".into()),
                upstream: Some(WireUpstream {
                    name: "origin/main".into(),
                    ahead: 1,
                    behind: 2,
                    gone: false,
                }),
                files: vec![WireChangedFile {
                    path: "a.rs".into(),
                    from: Some("b.rs".into()),
                    kind: WireChangeKind::Renamed,
                    added: Some(3),
                    removed: Some(4),
                }],
                omitted: 7,
                default_branch: None,
                has_remote: false,
                last_commit: Some(WireCommit {
                    sha: "abc1234".into(),
                    subject: "Add x".into(),
                }),
            })
        );
    }

    #[test]
    fn a_folder_in_no_repository_and_a_failure_say_so() {
        assert_eq!(
            status(Ok(Status::NotARepository)),
            WireGitStatus::NotARepository
        );
        assert_eq!(
            status(Err(GitError::Failed("dubious ownership".into()))),
            WireGitStatus::Unavailable {
                message: "dubious ownership".into()
            }
        );
    }
}
