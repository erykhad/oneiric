//! Reading one changed file's diff for a thread (ADR 0018): a query,
//! answered to the one connection that asked, never an event. The
//! thread's working folder comes from the engine's projection; the diff
//! from the user's `git` (`oneiric-git`), parsed into hunks and lines and
//! capped there.

use std::path::PathBuf;

use oneiric_core::WorkingFolder;
use oneiric_git::{DiffContent, DiffKind, DiffLine, FileDiff, Git, Hunk, LineKind};
use oneiric_protocol::ServerMessage;
use oneiric_protocol::git::{
    WireChangeKind, WireDiffContent, WireDiffLine, WireFileDiff, WireHunk, WireLineKind,
};

/// Why there is no diff, as the reply says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoDiff {
    /// The request cannot be met: `rejected`.
    Rejected(String),
    /// Git could not read it: `failed`.
    Failed(String),
}

/// Read the diff of `path` (renamed from `from`) in `folder`, the working
/// folder of the thread asked about (`None`: there is no such thread).
pub(crate) async fn read(
    folder: Option<WorkingFolder>,
    path: String,
    from: Option<String>,
) -> Result<WireFileDiff, NoDiff> {
    let dir = match folder {
        None => return Err(NoDiff::Rejected("There is no such thread.".into())),
        Some(WorkingFolder::Home) => {
            return Err(NoDiff::Rejected(
                "A thread in no project has no repository to diff.".into(),
            ));
        }
        Some(WorkingFolder::Project(root)) => PathBuf::from(root.as_str()),
        Some(WorkingFolder::Worktree(path)) => PathBuf::from(path),
    };
    if let Some(outside) = std::iter::once(&path)
        .chain(&from)
        .find(|named| !oneiric_git::is_repo_relative(named))
    {
        return Err(NoDiff::Rejected(format!(
            "{outside} is not a path inside the repository."
        )));
    }
    // Git blocks until it exits.
    let diff =
        tokio::task::spawn_blocking(move || Git::find()?.file_diff(&dir, &path, from.as_deref()))
            .await
            .map_err(|err| NoDiff::Failed(format!("reading the diff did not finish: {err}")))?
            .map_err(|err| NoDiff::Failed(err.to_string()))?;
    Ok(wire(diff))
}

/// The reply to request `request_id`.
pub(crate) fn reply(request_id: u64, read: Result<WireFileDiff, NoDiff>) -> ServerMessage {
    match read {
        Ok(diff) => ServerMessage::FileDiff { request_id, diff },
        Err(NoDiff::Rejected(reason)) => ServerMessage::Rejected { request_id, reason },
        Err(NoDiff::Failed(reason)) => ServerMessage::Failed { request_id, reason },
    }
}

/// A diff, for the wire.
fn wire(diff: FileDiff) -> WireFileDiff {
    WireFileDiff {
        path: diff.path,
        from: diff.from,
        kind: match diff.kind {
            DiffKind::Modified => WireChangeKind::Modified,
            DiffKind::Added => WireChangeKind::Added,
            DiffKind::Deleted => WireChangeKind::Deleted,
            DiffKind::Renamed => WireChangeKind::Renamed,
            DiffKind::Untracked => WireChangeKind::Untracked,
        },
        content: match diff.content {
            DiffContent::Text { hunks, truncated } => WireDiffContent::Text {
                hunks: hunks.into_iter().map(wire_hunk).collect(),
                truncated,
            },
            DiffContent::Binary => WireDiffContent::Binary,
        },
    }
}

fn wire_hunk(hunk: Hunk) -> WireHunk {
    WireHunk {
        old_start: hunk.old_start,
        old_lines: hunk.old_lines,
        new_start: hunk.new_start,
        new_lines: hunk.new_lines,
        section: hunk.section,
        lines: hunk.lines.into_iter().map(wire_line).collect(),
    }
}

fn wire_line(line: DiffLine) -> WireDiffLine {
    WireDiffLine {
        kind: match line.kind {
            LineKind::Context => WireLineKind::Context,
            LineKind::Added => WireLineKind::Added,
            LineKind::Removed => WireLineKind::Removed,
        },
        old: line.old,
        new: line.new,
        text: line.text,
        no_newline: line.no_newline,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_missing_or_projectless_thread_is_refused_before_git() {
        assert_eq!(
            read(None, "a".into(), None).await,
            Err(NoDiff::Rejected("There is no such thread.".into()))
        );
        assert!(matches!(
            read(Some(WorkingFolder::Home), "a".into(), None).await,
            Err(NoDiff::Rejected(reason)) if reason.contains("no project")
        ));
    }

    #[tokio::test]
    async fn a_path_outside_the_repository_is_refused() {
        let plain = tempfile::tempdir().unwrap();
        let folder = || {
            Some(WorkingFolder::Worktree(
                plain.path().to_str().unwrap().into(),
            ))
        };
        assert!(matches!(
            read(folder(), "../secret".into(), None).await,
            Err(NoDiff::Rejected(reason)) if reason.contains("../secret")
        ));
        assert!(matches!(
            read(folder(), "a".into(), Some("/etc/passwd".into())).await,
            Err(NoDiff::Rejected(_))
        ));
    }

    #[tokio::test]
    async fn a_folder_that_is_not_a_repository_fails_with_what_git_said() {
        let plain = tempfile::tempdir().unwrap();
        let folder = WorkingFolder::Worktree(plain.path().to_str().unwrap().to_owned());
        let read = read(Some(folder), "a.txt".into(), None).await;
        assert!(
            matches!(&read, Err(NoDiff::Failed(reason)) if reason.contains("not a git repository")),
            "{read:?}"
        );
    }

    #[test]
    fn a_diff_maps_to_the_wire_line_by_line() {
        let diff = FileDiff {
            path: "b.txt".into(),
            from: Some("a.txt".into()),
            kind: DiffKind::Renamed,
            content: DiffContent::Text {
                hunks: vec![Hunk {
                    old_start: 3,
                    old_lines: 1,
                    new_start: 3,
                    new_lines: 1,
                    section: "fn x()".into(),
                    lines: vec![DiffLine {
                        kind: LineKind::Added,
                        old: None,
                        new: Some(3),
                        text: "y".into(),
                        no_newline: true,
                    }],
                }],
                truncated: true,
            },
        };
        assert_eq!(
            wire(diff),
            WireFileDiff {
                path: "b.txt".into(),
                from: Some("a.txt".into()),
                kind: WireChangeKind::Renamed,
                content: WireDiffContent::Text {
                    hunks: vec![WireHunk {
                        old_start: 3,
                        old_lines: 1,
                        new_start: 3,
                        new_lines: 1,
                        section: "fn x()".into(),
                        lines: vec![WireDiffLine {
                            kind: WireLineKind::Added,
                            old: None,
                            new: Some(3),
                            text: "y".into(),
                            no_newline: true,
                        }],
                    }],
                    truncated: true,
                },
            }
        );
        assert_eq!(
            reply(2, Err(NoDiff::Failed("broke".into()))),
            ServerMessage::Failed {
                request_id: 2,
                reason: "broke".into()
            }
        );
    }
}
