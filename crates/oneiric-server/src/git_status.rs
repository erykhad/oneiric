//! Reading the git status of the thread a connection follows (ADR 0015).
//!
//! The status is observed, not recorded: it is read from the thread's
//! working folder ([`EngineHandle::working_folder`]: its worktree once
//! ready, else its project's root) through the user's `git`
//! (`oneiric-git`), off the async runtime, and sent to that connection
//! only. The connection asks for it when it starts following a thread,
//! when the thread's row changes while no turn runs (a turn ended, its
//! worktree became ready), when its worktree becomes ready mid-turn, and
//! when the client sends `refresh_git_status`, when a background fetch
//! changed something ([`crate::auto_fetch`]) and when the settings give
//! the default branch another fallback; never on a timer. The
//! commits its `HEAD` reaches, local apart from remote, come with it
//! (ADR 0019).

use std::path::PathBuf;

use oneiric_core::{ProjectRoot, ThreadId, WorkingFolder};
use oneiric_engine::{EngineError, EngineHandle};
use oneiric_git::{
    Author, BranchCommit, BranchCommits, ChangeKind, Git, GitError, RepoStatus, Staging, Status,
};
use oneiric_protocol::git::{
    WireBranchCommits, WireChangeKind, WireChangeSources, WireChangedFile, WireChangesSource,
    WireCommit, WireCommitAuthor, WireGitStatus, WireHistoryCommit, WireRepoStatus,
    WireSourceChanges, WireStaging, WireUpstream,
};
use oneiric_settings::Loaded;
use tokio::sync::watch;

/// A status read for a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Read {
    pub thread_id: ThreadId,
    /// The folder it was read from.
    pub folder: WorkingFolder,
    pub status: WireGitStatus,
    pub fallback: Fallback,
}

impl Read {
    /// The folder of a repository with somewhere to fetch from, if it is
    /// one.
    pub(crate) fn fetchable(&self) -> Option<PathBuf> {
        match &self.status {
            WireGitStatus::Repository(repo) if repo.has_remote => dir_of(&self.folder),
            _ => None,
        }
    }
}

/// The fallback for a default branch (`git.fallbackBranchName`) in the
/// threads of a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fallback {
    /// `None` for a thread in no project.
    pub project: Option<ProjectRoot>,
    pub branch: String,
}

impl Fallback {
    /// The one `settings` have for the project of `thread_id`.
    async fn of(
        engine: &EngineHandle,
        settings: &watch::Receiver<Loaded>,
        thread_id: ThreadId,
    ) -> Result<Self, EngineError> {
        let project = engine.project_root_of(thread_id).await?;
        let branch = fallback_branch(&settings.borrow(), project.as_ref());
        Ok(Self { project, branch })
    }

    /// Whether `settings` have another one by now.
    pub(crate) fn is_stale(&self, settings: &Loaded) -> bool {
        fallback_branch(settings, self.project.as_ref()) != self.branch
    }
}

/// The fallback for a default branch in the project at `root`.
pub(crate) fn fallback_branch(settings: &Loaded, root: Option<&ProjectRoot>) -> String {
    let settings = settings.settings_for(root.map(ProjectRoot::as_str));
    settings.git.fallback_branch_name.clone()
}

/// The folder git runs in for a thread that works in `folder`; `None` for a
/// thread in no project.
pub(crate) fn dir_of(folder: &WorkingFolder) -> Option<PathBuf> {
    match folder {
        WorkingFolder::Home => None,
        WorkingFolder::Project(root) => Some(PathBuf::from(root.as_str())),
        WorkingFolder::Worktree(path) => Some(PathBuf::from(path)),
    }
}

/// Read `thread_id`'s git status, as `settings` have it for its project;
/// `None` if the thread does not exist.
pub(crate) async fn read(
    engine: &EngineHandle,
    settings: &watch::Receiver<Loaded>,
    thread_id: ThreadId,
) -> Result<Option<Read>, EngineError> {
    let Some(folder) = engine.working_folder(thread_id).await? else {
        return Ok(None);
    };
    let fallback = Fallback::of(engine, settings, thread_id).await?;
    let status = match dir_of(&folder) {
        None => WireGitStatus::NoProject,
        Some(dir) => {
            let branch = fallback.branch.clone();
            let read =
                tokio::task::spawn_blocking(move || Git::find()?.status(&dir, &branch)).await;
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
        fallback,
    }))
}

/// Stage (or, with `staged` false, unstage) `paths` in `thread_id`'s
/// working folder, if git may change it now ([`oneiric_core::git_folder`]:
/// a repository's, while no turn or git action runs). The index is
/// observed, like the status, so nothing is recorded. Returns why not, if
/// it did not.
pub(crate) async fn stage(
    engine: &EngineHandle,
    thread_id: ThreadId,
    paths: Vec<String>,
    staged: bool,
) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let folder = engine
        .git_folder(thread_id)
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| err.to_string())?;
    let dir = match folder {
        WorkingFolder::Project(root) => PathBuf::from(root.as_str()),
        WorkingFolder::Worktree(path) => PathBuf::from(path),
        WorkingFolder::Home => return Err("a thread in no project has no repository".into()),
    };
    tokio::task::spawn_blocking(move || {
        let git = Git::find()?;
        if staged {
            git.stage(&dir, &paths)
        } else {
            git.unstage(&dir, &paths)
        }
    })
    .await
    .map_err(|err| format!("git did not finish: {err}"))?
    .map_err(|err| err.to_string())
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
    let (commits, commits_unavailable) = match status.commits.map(|commits| *commits) {
        Some(Ok(commits)) => (Some(Box::new(branch_commits(commits))), None),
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
        files: status.files.into_iter().map(wire_file).collect(),
        omitted: u32::try_from(status.omitted).unwrap_or(u32::MAX),
        default_branch: status.default_branch,
        has_remote: status.has_remote,
        commits,
        commits_unavailable,
        last_commit: status.last_commit.map(|commit| WireCommit {
            sha: commit.sha,
            subject: commit.subject,
            has_parent: commit.has_parent,
        }),
    }
}

/// The commits `HEAD` reaches, local apart from remote (ADR 0019).
fn branch_commits(commits: BranchCommits) -> WireBranchCommits {
    WireBranchCommits {
        local: commits.local.into_iter().map(commit).collect(),
        remote: commits.remote.into_iter().map(commit).collect(),
        more: commits.more,
        user_name: commits.user_name,
    }
}

fn commit(commit: BranchCommit) -> WireHistoryCommit {
    WireHistoryCommit {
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

/// A changed file, for the wire.
fn wire_file(file: oneiric_git::ChangedFile) -> WireChangedFile {
    WireChangedFile {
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
        staging: match file.staging {
            Staging::Unstaged => WireStaging::Unstaged,
            Staging::Staged => WireStaging::Staged,
            Staging::Partial => WireStaging::Partial,
        },
    }
}

/// The folder git reads thread `thread_id`'s repository from: its working
/// folder, unless it is in no project.
async fn repo_dir(engine: &EngineHandle, thread_id: ThreadId) -> Result<PathBuf, String> {
    match engine
        .working_folder(thread_id)
        .await
        .map_err(|err| err.to_string())?
    {
        Some(WorkingFolder::Project(root)) => Ok(PathBuf::from(root.as_str())),
        Some(WorkingFolder::Worktree(path)) => Ok(PathBuf::from(path)),
        Some(WorkingFolder::Home) => Err("A thread in no project has no repository.".into()),
        None => Err("There is no such thread.".into()),
    }
}

/// Read thread `thread_id`'s changes from `source` (ADR 0018), as the
/// reply to `read_changes`.
pub(crate) async fn changes(
    engine: &EngineHandle,
    request_id: u64,
    thread_id: ThreadId,
    source: WireChangesSource,
) -> oneiric_protocol::ServerMessage {
    let read = async {
        let dir = repo_dir(engine, thread_id).await?;
        let wanted = source.clone();
        tokio::task::spawn_blocking(move || {
            let git = Git::find().map_err(|err| err.to_string())?;
            let read = match wanted {
                WireChangesSource::Uncommitted => {
                    return Err("The uncommitted changes are the git status.".to_owned());
                }
                WireChangesSource::Base { branch } => git.base_changes(&dir, &branch),
                WireChangesSource::Commit { sha } => git.commit_changes(&dir, &sha),
                WireChangesSource::Turn { turn } => git.turn_changes(&dir, thread_id.get(), turn),
            };
            read.map_err(|err| err.to_string())
        })
        .await
        .map_err(|err| format!("git did not finish: {err}"))?
    };
    let changes = match read.await {
        Ok(changes) => WireSourceChanges::Files {
            files: changes.files.into_iter().map(wire_file).collect(),
            omitted: u32::try_from(changes.omitted).unwrap_or(u32::MAX),
        },
        Err(message) => WireSourceChanges::Unavailable { message },
    };
    oneiric_protocol::ServerMessage::Changes {
        request_id,
        thread_id: oneiric_protocol::ThreadId::new(thread_id.get()),
        source,
        changes,
    }
}

/// Read what the mode menu offers for thread `thread_id`, as the reply to
/// `read_change_sources`: nothing to offer when git cannot say.
pub(crate) async fn sources(
    engine: &EngineHandle,
    settings: &watch::Receiver<Loaded>,
    thread_id: ThreadId,
) -> oneiric_protocol::ServerMessage {
    let read = async {
        let dir = repo_dir(engine, thread_id).await?;
        let fallback = Fallback::of(engine, settings, thread_id).await;
        let fallback = fallback.map_err(|err| err.to_string())?.branch;
        tokio::task::spawn_blocking(move || {
            let git = Git::find().map_err(|err| err.to_string())?;
            let sources = git
                .sources(&dir, &fallback)
                .map_err(|err| err.to_string())?;
            let turns = git
                .snapshotted_turns(&dir, thread_id.get())
                .unwrap_or_default();
            Ok::<_, String>(WireChangeSources {
                branches: sources.branches,
                commits: sources
                    .commits
                    .into_iter()
                    .map(|commit| WireCommit {
                        sha: commit.sha,
                        subject: commit.subject,
                        has_parent: commit.has_parent,
                    })
                    .collect(),
                turns,
            })
        })
        .await
        .map_err(|err| format!("git did not finish: {err}"))?
    };
    let sources = read.await.unwrap_or_else(|message| {
        tracing::debug!(%thread_id, %message, "no change sources");
        WireChangeSources::default()
    });
    oneiric_protocol::ServerMessage::ChangeSources {
        thread_id: oneiric_protocol::ThreadId::new(thread_id.get()),
        sources,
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
                staging: Staging::Partial,
            }],
            omitted: 7,
            default_branch: None,
            has_remote: false,
            last_commit: Some(oneiric_git::Commit {
                sha: "abc1234".into(),
                subject: "Add x".into(),
                has_parent: true,
            }),
            commits: Some(Box::new(Ok(BranchCommits {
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
                    staging: WireStaging::Partial,
                }],
                omitted: 7,
                default_branch: None,
                has_remote: false,
                last_commit: Some(WireCommit {
                    sha: "abc1234".into(),
                    subject: "Add x".into(),
                    has_parent: true,
                }),
                commits: Some(Box::new(WireBranchCommits {
                    local: vec![WireHistoryCommit {
                        sha: "abcdef1234".into(),
                        short_sha: "abcdef1".into(),
                        subject: "Add a limiter".into(),
                        author: WireCommitAuthor::Claude,
                        committed_at_ms: 9,
                    }],
                    remote: vec![WireHistoryCommit {
                        sha: "1234".into(),
                        short_sha: "123".into(),
                        subject: "Theirs".into(),
                        author: WireCommitAuthor::Other { name: "Ada".into() },
                        committed_at_ms: 8,
                    }],
                    more: true,
                    user_name: None,
                })),
                commits_unavailable: None,
            })
        );
    }

    /// The status stands when only its commits could not be read.
    #[test]
    fn commits_git_could_not_read_say_why_and_leave_the_rest() {
        let status = RepoStatus {
            branch: Some("main".into()),
            commits: Some(Box::new(Err("fatal: bad object HEAD".into()))),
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
