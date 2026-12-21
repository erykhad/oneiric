//! What a pull request changes, line by line, for the Pull requests
//! panel's Changes tab (ADR 0022). GraphQL has no patches, so this is the
//! REST API's list of its files, a hundred a page; read only while the tab
//! shows, and again only when the pull request's commits change.

use serde::Deserialize;

use crate::diff::{Hunk, parse_patch};
use crate::overview::{ChangedFile, FileChange};
use crate::pulls::QueryError;
use crate::remote::Repo;
use crate::run::Gh;

/// How many files a page has, and how many pages are read.
const PER_PAGE: usize = 100;
const PAGES: usize = 3;
/// The most lines of one file, and of them all, that are kept.
const FILE_LINES: usize = 3_000;
const ALL_LINES: usize = 20_000;

/// The files a pull request changes, with their diffs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullChanges {
    pub files: Vec<FileDiff>,
    /// It may change more files than were read.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub file: ChangedFile,
    pub hunks: Vec<Hunk>,
    /// Why there are no hunks, when lines changed or may have.
    pub missing: Option<NoDiff>,
}

/// Why a file's diff is not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoDiff {
    /// It is binary, or empty.
    NoLines,
    /// It is too large to send.
    TooLarge,
}

/// The files pull request `number` of `repo` changes.
pub async fn pull_request_changes(
    gh: &dyn Gh,
    repo: &Repo,
    number: u64,
) -> Result<PullChanges, QueryError> {
    let mut changes = PullChanges::default();
    let mut lines = 0;
    for page in 1..=PAGES {
        let ran = gh.run(args(repo, number, page)).await?;
        if !ran.success {
            let said = ran.stderr.trim();
            return Err(QueryError::Failed(if said.is_empty() {
                "gh failed and did not say why".to_owned()
            } else {
                said.to_owned()
            }));
        }
        let nodes: Vec<FileNode> = serde_json::from_str(ran.stdout.trim()).map_err(|err| {
            QueryError::Failed(format!("GitHub's answer could not be read: {err}"))
        })?;
        changes.more = nodes.len() == PER_PAGE;
        changes
            .files
            .extend(nodes.into_iter().map(|node| node.into_diff(&mut lines)));
        if !changes.more {
            break;
        }
    }
    Ok(changes)
}

fn args(repo: &Repo, number: u64, page: usize) -> Vec<String> {
    vec![
        "api".into(),
        format!(
            "repos/{}/{}/pulls/{number}/files?per_page={PER_PAGE}&page={page}",
            repo.owner, repo.name
        ),
    ]
}

#[derive(Deserialize)]
struct FileNode {
    filename: String,
    previous_filename: Option<String>,
    status: String,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
    patch: Option<String>,
}

impl FileNode {
    /// The file with its hunks, unless they would take `lines`, those kept
    /// so far, over the most kept.
    fn into_diff(self, lines: &mut usize) -> FileDiff {
        let changed = self.additions + self.deletions;
        let mut hunks = self.patch.as_deref().map(parse_patch).unwrap_or_default();
        let count: usize = hunks.iter().map(|hunk| hunk.lines.len()).sum();
        let change = match self.status.as_str() {
            "added" | "copied" => FileChange::Added,
            "removed" => FileChange::Deleted,
            "renamed" => FileChange::Renamed,
            _ => FileChange::Modified,
        };
        let missing = if count > FILE_LINES || *lines + count > ALL_LINES {
            hunks.clear();
            Some(NoDiff::TooLarge)
        } else if count > 0 {
            *lines += count;
            None
        } else if changed > 0 {
            // GitHub leaves a large patch out.
            Some(NoDiff::TooLarge)
        } else if change == FileChange::Renamed {
            None
        } else {
            Some(NoDiff::NoLines)
        };
        FileDiff {
            file: ChangedFile {
                path: self.filename,
                from: self.previous_filename,
                additions: self.additions,
                deletions: self.deletions,
                change,
            },
            hunks,
            missing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(status: &str, changed: u64, patch: Option<String>) -> FileNode {
        FileNode {
            filename: "src/a.rs".into(),
            previous_filename: (status == "renamed").then(|| "src/b.rs".into()),
            status: status.into(),
            additions: changed,
            deletions: 0,
            patch,
        }
    }

    fn patch(lines: usize) -> Option<String> {
        Some(format!("@@ -0,0 +1,{lines} @@\n{}", "+x\n".repeat(lines)))
    }

    #[test]
    fn the_page_goes_in_the_path() {
        assert_eq!(
            args(&Repo::new("octo", "app"), 31, 2),
            ["api", "repos/octo/app/pulls/31/files?per_page=100&page=2"]
        );
    }

    #[test]
    fn a_file_without_its_lines_says_why() {
        let missing = |node: FileNode| node.into_diff(&mut 0).missing;
        assert_eq!(missing(node("added", 2, patch(2))), None);
        assert_eq!(missing(node("modified", 0, None)), Some(NoDiff::NoLines));
        assert_eq!(missing(node("modified", 9, None)), Some(NoDiff::TooLarge));
        assert_eq!(missing(node("renamed", 0, None)), None);
        let huge = FILE_LINES + 1;
        let diff = node("added", huge as u64, patch(huge)).into_diff(&mut 0);
        assert_eq!(diff.missing, Some(NoDiff::TooLarge));
        assert!(diff.hunks.is_empty());
    }

    #[test]
    fn past_the_most_lines_later_files_come_without_theirs() {
        let mut lines = ALL_LINES - 1;
        let over = node("added", 2, patch(2)).into_diff(&mut lines);
        assert_eq!(over.missing, Some(NoDiff::TooLarge));
        let last = node("added", 1, patch(1)).into_diff(&mut lines);
        assert_eq!((last.missing, lines), (None, ALL_LINES));
    }
}
