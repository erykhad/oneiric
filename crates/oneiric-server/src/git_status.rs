//! Reading the git status of the thread a connection follows (ADR 0015).
//!
//! The status is observed, not recorded: it is read from the thread's
//! working folder ([`EngineHandle::working_folder`]: its worktree once
//! ready, else its project's root) through the user's `git`
//! (`oneiric-git`), off the async runtime, and sent to that connection
//! only. The connection asks for it when it starts following a thread,
//! when the thread's row changes while no turn runs (a turn ended, its
//! worktree became ready), when its worktree becomes ready mid-turn, and
//! when the client sends `refresh_git_status`; never on a timer. The
//! commits its `HEAD` reaches, local apart from remote, come with it
//! (ADR 0018).

use std::path::PathBuf;

use oneiric_core::{ThreadId, WorkingFolder};
use oneiric_engine::{EngineError, EngineHandle};
use oneiric_git::{
    Author, BranchCommit, BranchCommits, ChangeKind, Git, GitError, RepoStatus, Status,
};
use oneiric_protocol::git::{
    WireBranchCommits, WireChangeKind, WireChangedFile, WireCommit, WireCommitAuthor,
    WireGitStatus, WireRepoStatus, WireUpstream,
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
    let (commits, commits_unavailable) = match status.commits {
        Some(Ok(commits)) => (Some(branch_commits(*commits)), None),
        Some(Err(message)) => (None, Some(message)),
        None => (None, None),
    };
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
        commits,
        commits_unavailable,
    }
}

/// The commits `HEAD` reaches, local apart from remote (ADR 0018).
fn branch_commits(commits: BranchCommits) -> WireBranchCommits {
    WireBranchCommits {
        local: commits.local.into_iter().map(commit).collect(),
        remote: commits.remote.into_iter().map(commit).collect(),
        more: commits.more,
        user_name: commits.user_name,
    }
}

fn commit(commit: BranchCommit) -> WireCommit {
    WireCommit {
        sha: commit.sha,
        short_sha: commit.short_sha,
        subject: commit.subject,
        author: match commit.author {
            Author::You => WireCommitAuthor::You,
            Author::Claude => WireCommitAuthor::Claude,
            Author::Other(name) => WireCommitAuthor::Other { name },
        },
        committed_at_ms: commit.committed_at_ms,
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
            commits: Some(Ok(Box::new(BranchCommits {
                local: vec![BranchCommit {
                    sha: "abcdef1234".into(),
                    short_sha: "abcdef1".into(),
                    subject: "Add a limiter".into(),
                    author: Author::Claude,
                    committed_at_ms: 9,
                }],
                remote: vec![BranchCommit {
                    sha: "1234".into(),
                    short_sha: "123".into(),
                    subject: "Theirs".into(),
                    author: Author::Other("Ada".into()),
                    committed_at_ms: 8,
                }],
                more: true,
                user_name: None,
            }))),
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
                commits: Some(WireBranchCommits {
                    local: vec![WireCommit {
                        sha: "abcdef1234".into(),
                        short_sha: "abcdef1".into(),
                        subject: "Add a limiter".into(),
                        author: WireCommitAuthor::Claude,
                        committed_at_ms: 9,
                    }],
                    remote: vec![WireCommit {
                        sha: "1234".into(),
                        short_sha: "123".into(),
                        subject: "Theirs".into(),
                        author: WireCommitAuthor::Other { name: "Ada".into() },
                        committed_at_ms: 8,
                    }],
                    more: true,
                    user_name: None,
                }),
                commits_unavailable: None,
            })
        );
    }

    /// The status stands when only its commits could not be read.
    #[test]
    fn commits_git_could_not_read_say_why_and_leave_the_rest() {
        let status = RepoStatus {
            branch: Some("main".into()),
            commits: Some(Err("fatal: bad object HEAD".into())),
            ..RepoStatus::default()
        };
        let wire = repo_status(status);
        assert_eq!(wire.branch.as_deref(), Some("main"));
        assert_eq!(wire.commits, None);
        assert_eq!(
            wire.commits_unavailable.as_deref(),
            Some("fatal: bad object HEAD")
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
