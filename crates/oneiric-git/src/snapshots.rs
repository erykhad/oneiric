//! A thread's turn snapshots, and the changes of a source other than the
//! working tree: a branch's (against a base), one commit's, or one
//! turn's (ADR 0018).
//!
//! A snapshot is the working tree as a git tree object, made as T3 Code
//! makes its checkpoints: the user's index copied to a scratch index (so
//! git's stat cache keeps it fast), every change staged into it
//! (untracked files too, ignored ones not), `git write-tree`, and the
//! tree pinned under a ref of the thread's own
//! (`refs/oneiric/threads/<id>/turns/<n>/{start,end}`). The user's index,
//! branches and history are never touched; the refs keep the trees from
//! git's garbage collection until the thread is deleted.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::status::{MAX_FILES, parse_numstat};
use crate::{ChangeKind, ChangedFile, Commit, Git, GitError, Staging};

/// Which end of a turn a snapshot is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnPoint {
    Start,
    End,
}

/// The files of a source, as a status lists them (sorted, cut at
/// [`MAX_FILES`]), none staged.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileChanges {
    pub files: Vec<ChangedFile>,
    /// How many more files changed than `files` lists.
    pub omitted: usize,
}

/// What the changes menu offers for a repository: its branches (the
/// default first), the commits of the checked-out branch, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sources {
    pub branches: Vec<String>,
    pub commits: Vec<Commit>,
}

/// The most commits [`Git::sources`] lists.
pub const MAX_COMMITS: usize = 50;

/// The ref thread `thread`'s snapshot of turn `turn` at `point` is kept
/// under.
pub fn turn_ref(thread: u64, turn: u64, point: TurnPoint) -> String {
    let point = match point {
        TurnPoint::Start => "start",
        TurnPoint::End => "end",
    };
    format!("{}{turn}/{point}", turns_prefix(thread))
}

fn turns_prefix(thread: u64) -> String {
    format!("refs/oneiric/threads/{thread}/turns/")
}

impl Git {
    /// Snapshot `dir`'s working tree and keep it as `refname`.
    pub fn snapshot(&self, dir: &Path, refname: &str) -> Result<(), GitError> {
        let tree = self.working_tree(dir)?;
        self.run(dir, ["update-ref", refname, &tree]).map(drop)
    }

    /// Delete every snapshot of thread `thread` from the repository `dir`
    /// is in.
    pub fn drop_snapshots(&self, dir: &Path, thread: u64) -> Result<(), GitError> {
        let prefix = format!("refs/oneiric/threads/{thread}/");
        let out = self.run(dir, ["for-each-ref", "--format=%(refname)", &prefix])?;
        for refname in String::from_utf8_lossy(&out).lines() {
            self.run(dir, ["update-ref", "-d", refname.trim()])?;
        }
        Ok(())
    }

    /// The turns of thread `thread` with both snapshots, oldest first.
    pub fn snapshotted_turns(&self, dir: &Path, thread: u64) -> Result<Vec<u64>, GitError> {
        let prefix = turns_prefix(thread);
        let out = self.run(dir, ["for-each-ref", "--format=%(refname)", &prefix])?;
        let mut points: HashMap<u64, (bool, bool)> = HashMap::new();
        for refname in String::from_utf8_lossy(&out).lines() {
            let Some((turn, point)) = refname
                .trim()
                .strip_prefix(&prefix)
                .and_then(|rest| rest.split_once('/'))
            else {
                continue;
            };
            let Ok(turn) = turn.parse::<u64>() else {
                continue;
            };
            let entry = points.entry(turn).or_default();
            match point {
                "start" => entry.0 = true,
                "end" => entry.1 = true,
                _ => {}
            }
        }
        let mut turns: Vec<u64> = points
            .into_iter()
            .filter(|(_, (start, end))| *start && *end)
            .map(|(turn, _)| turn)
            .collect();
        turns.sort_unstable();
        Ok(turns)
    }

    /// What thread `thread`'s turn `turn` changed: its start snapshot
    /// against its end one.
    pub fn turn_changes(
        &self,
        dir: &Path,
        thread: u64,
        turn: u64,
    ) -> Result<FileChanges, GitError> {
        let start = turn_ref(thread, turn, TurnPoint::Start);
        let end = turn_ref(thread, turn, TurnPoint::End);
        self.tree_changes(dir, &[&start, &end])
    }

    /// What commit `sha` changed against its parent (everything, for a
    /// first commit).
    pub fn commit_changes(&self, dir: &Path, sha: &str) -> Result<FileChanges, GitError> {
        let sha = not_an_option(sha)?;
        // A merge against its first parent: what it brought in.
        self.tree_changes(dir, &["--diff-merges=first-parent", "--root", sha])
    }

    /// What differs between where the checked-out branch left `base` (their
    /// merge base) and the working tree, untracked files included, as
    /// Zed's branch mode shows it.
    pub fn base_changes(&self, dir: &Path, base: &str) -> Result<FileChanges, GitError> {
        let base = not_an_option(base)?;
        let out = self.run(dir, ["merge-base", base, "HEAD"])?;
        let merge_base = String::from_utf8_lossy(&out).trim().to_owned();
        let tree = self.working_tree(dir)?;
        self.tree_changes(dir, &[&merge_base, &tree])
    }

    /// The branches (the default first, then local ones, then remote
    /// ones) and the checked-out branch's commits: those not on the
    /// default branch, or, on it, the latest, at most [`MAX_COMMITS`].
    pub fn sources(&self, dir: &Path) -> Result<Sources, GitError> {
        let out = self.run(
            dir,
            [
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads",
                "refs/remotes",
            ],
        )?;
        let mut branches: Vec<String> = String::from_utf8_lossy(&out)
            .lines()
            .map(str::trim)
            // A remote's `HEAD` names another of its branches.
            .filter(|name| !name.ends_with("/HEAD"))
            .filter_map(|name| {
                name.strip_prefix("refs/heads/")
                    .or_else(|| name.strip_prefix("refs/remotes/"))
            })
            .map(str::to_owned)
            .collect();
        // The default branch, here or only on the remote.
        let default = self.default_branch(dir).and_then(|default| {
            [default.clone(), format!("origin/{default}")]
                .into_iter()
                .find(|name| branches.contains(name))
        });
        if let Some(default) = &default
            && let Some(at) = branches.iter().position(|name| name == default)
        {
            let default = branches.remove(at);
            branches.insert(0, default);
        }
        let current = self
            .run(dir, ["symbolic-ref", "--quiet", "--short", "HEAD"])
            .ok()
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned());
        let range = match (&default, &current) {
            (Some(default), Some(current))
                if default != current && default != &format!("origin/{current}") =>
            {
                format!("{default}..HEAD")
            }
            _ => "HEAD".to_owned(),
        };
        let max = format!("--max-count={MAX_COMMITS}");
        let commits = match self.run(dir, ["log", &max, "-z", "--format=%h%x1f%s%x1f%p", &range]) {
            Ok(out) => parse_log(&out),
            // A repository with no commit yet has no log.
            Err(_) => Vec::new(),
        };
        Ok(Sources { branches, commits })
    }

    /// `dir`'s working tree as a tree object: the user's index copied to
    /// a scratch index, every change staged into it, written.
    fn working_tree(&self, dir: &Path) -> Result<String, GitError> {
        let scratch = Scratch::new(self, dir)?;
        let env = [("GIT_INDEX_FILE", scratch.path.as_os_str())];
        let copied = self
            .run(
                dir,
                ["rev-parse", "--path-format=absolute", "--git-path", "index"],
            )
            .ok()
            .map(|out| PathBuf::from(String::from_utf8_lossy(&out).trim()))
            .is_some_and(|index| fs::copy(index, &scratch.path).is_ok());
        if !copied {
            // No index yet: start from the last commit, or from nothing.
            if self.run_env(dir, ["read-tree", "HEAD"], &env).is_err() {
                self.run_env(dir, ["read-tree", "--empty"], &env)?;
            }
        }
        // A file another process holds open (a dev server's log, a
        // database) is skipped, not the whole snapshot: git still exits
        // non-zero then, so whether the tree can be written decides.
        let _ = self.run_env(dir, ["add", "-A", "--ignore-errors", "--", ":/"], &env);
        let out = self.run_env(dir, ["write-tree"], &env)?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// The files that differ between the two trees `args` name (or one
    /// commit and its parent), with their kinds and line counts.
    fn tree_changes(&self, dir: &Path, args: &[&str]) -> Result<FileChanges, GitError> {
        let diff = |format: &'static str| -> Result<Vec<u8>, GitError> {
            let mut all: Vec<&OsStr> = ["diff-tree", "--no-commit-id", "-r", "-M", "-z", format]
                .into_iter()
                .map(OsStr::new)
                .collect();
            all.extend(args.iter().map(OsStr::new));
            self.run(dir, all)
        };
        let counts = parse_numstat(&diff("--numstat")?);
        let mut files = parse_name_status(&diff("--name-status")?);
        for file in &mut files {
            file.lines = counts.get(&file.path).copied().flatten();
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let omitted = files.len().saturating_sub(MAX_FILES);
        files.truncate(MAX_FILES);
        Ok(FileChanges { files, omitted })
    }
}

/// `arg`, a branch or commit a client named, unless git would read it as
/// an option.
fn not_an_option(arg: &str) -> Result<&str, GitError> {
    if arg.starts_with('-') {
        return Err(GitError::Failed(format!(
            "{arg:?} is not a branch or commit."
        )));
    }
    Ok(arg)
}

/// A scratch index in the repository's git folder, removed when dropped.
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(git: &Git, dir: &Path) -> Result<Self, GitError> {
        let out = git.run(
            dir,
            ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let common = PathBuf::from(String::from_utf8_lossy(&out).trim());
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        Ok(Self {
            path: common.join(format!(
                "oneiric-snapshot-index-{}-{nanos}",
                std::process::id()
            )),
        })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_file(self.path.with_extension("lock"));
    }
}

/// Read `git diff-tree --name-status -z` output: each file's kind and
/// path, and where a rename came from.
fn parse_name_status(out: &[u8]) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let mut fields = out
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
        .map(String::from_utf8_lossy);
    while let Some(status) = fields.next() {
        let file = |kind, path: String, from| ChangedFile {
            path,
            from,
            kind,
            lines: None,
            staging: Staging::Unstaged,
        };
        match status.chars().next() {
            Some('R') => {
                let (Some(from), Some(to)) = (fields.next(), fields.next()) else {
                    break;
                };
                files.push(file(
                    ChangeKind::Renamed,
                    to.into_owned(),
                    Some(from.into_owned()),
                ));
            }
            Some(kind) => {
                let Some(path) = fields.next() else {
                    break;
                };
                let kind = match kind {
                    'A' => ChangeKind::Added,
                    'D' => ChangeKind::Deleted,
                    _ => ChangeKind::Modified,
                };
                files.push(file(kind, path.into_owned(), None));
            }
            None => {}
        }
    }
    files
}

/// Read `git log -z --format=%h%x1f%s%x1f%p` output.
fn parse_log(out: &[u8]) -> Vec<Commit> {
    out.split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            let entry = String::from_utf8_lossy(entry);
            let mut fields = entry.trim_start_matches('\n').split('\x1f');
            Some(Commit {
                sha: fields.next()?.to_owned(),
                subject: fields.next().unwrap_or_default().to_owned(),
                has_parent: fields
                    .next()
                    .is_some_and(|parents| !parents.trim().is_empty()),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git() -> Git {
        Git::find().unwrap()
    }

    /// A repository on `main` with one commit, a file in it.
    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let git = git();
        let root = dir.path();
        git.run(root, ["init", "-q", "-b", "main"]).unwrap();
        git.run(root, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(root, ["config", "user.name", "Test"]).unwrap();
        git.run(root, ["config", "core.autocrlf", "false"]).unwrap();
        fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        git.run(root, ["add", "."]).unwrap();
        git.run(root, ["commit", "-q", "-m", "first"]).unwrap();
        dir
    }

    fn paths(changes: &FileChanges) -> Vec<(String, ChangeKind)> {
        changes
            .files
            .iter()
            .map(|file| (file.path.clone(), file.kind))
            .collect()
    }

    /// A turn's changes are its start snapshot against its end one: what
    /// changed during it, a new untracked file and a deletion too, and not
    /// what was there before. The user's index is left alone.
    #[test]
    fn a_turn_is_what_changed_between_its_snapshots() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        fs::write(root.join("before.txt"), "already here\n").unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::Start))
            .unwrap();
        fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        fs::write(root.join("new.txt"), "new\n").unwrap();
        fs::remove_file(root.join("before.txt")).unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::End)).unwrap();

        let changes = git.turn_changes(root, 4, 1).unwrap();
        assert_eq!(
            paths(&changes),
            [
                ("a.txt".into(), ChangeKind::Modified),
                ("before.txt".into(), ChangeKind::Deleted),
                ("new.txt".into(), ChangeKind::Added),
            ]
        );
        let a = &changes.files[0];
        assert_eq!(
            a.lines,
            Some(crate::LineCounts {
                added: 1,
                removed: 0
            })
        );
        let status = git.run(root, ["status", "--porcelain"]).unwrap();
        assert_eq!(
            String::from_utf8(status).unwrap(),
            " M a.txt\n?? new.txt\n",
            "nothing staged"
        );
        assert_eq!(git.snapshotted_turns(root, 4).unwrap(), [1]);
        git.drop_snapshots(root, 4).unwrap();
        assert!(git.snapshotted_turns(root, 4).unwrap().is_empty());
    }

    #[test]
    fn a_commit_is_what_it_changed_against_its_parent() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        git.run(root, ["mv", "a.txt", "b.txt"]).unwrap();
        fs::write(root.join("c.txt"), "c\n").unwrap();
        git.run(root, ["add", "."]).unwrap();
        git.run(root, ["commit", "-q", "-m", "second"]).unwrap();
        let changes = git.commit_changes(root, "HEAD").unwrap();
        assert_eq!(
            paths(&changes),
            [
                ("b.txt".into(), ChangeKind::Renamed),
                ("c.txt".into(), ChangeKind::Added),
            ]
        );
        assert_eq!(changes.files[0].from.as_deref(), Some("a.txt"));
        let first = git.commit_changes(root, "HEAD~1").unwrap();
        assert_eq!(paths(&first), [("a.txt".into(), ChangeKind::Added)]);
        assert!(git.commit_changes(root, "--output=x").is_err());
    }

    #[test]
    fn a_merge_is_what_it_brought_in() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        git.run(root, ["switch", "-q", "-c", "side"]).unwrap();
        fs::write(root.join("side.txt"), "side\n").unwrap();
        git.run(root, ["add", "."]).unwrap();
        git.run(root, ["commit", "-q", "-m", "on the side"])
            .unwrap();
        git.run(root, ["switch", "-q", "main"]).unwrap();
        fs::write(root.join("main.txt"), "main\n").unwrap();
        git.run(root, ["add", "."]).unwrap();
        git.run(root, ["commit", "-q", "-m", "on main"]).unwrap();
        git.run(root, ["merge", "-q", "--no-edit", "side"]).unwrap();
        let merged = git.commit_changes(root, "HEAD").unwrap();
        assert_eq!(paths(&merged), [("side.txt".into(), ChangeKind::Added)]);
    }

    /// Zed's branch mode: since the branch left its base, committed or
    /// not, untracked files too; what the base did since is not listed.
    #[test]
    fn a_branch_is_what_differs_from_its_base_up_to_the_working_tree() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        git.run(root, ["switch", "-q", "-c", "feature"]).unwrap();
        fs::write(root.join("a.txt"), "changed\n").unwrap();
        git.run(root, ["commit", "-q", "-am", "on the branch"])
            .unwrap();
        fs::write(root.join("wip.txt"), "wip\n").unwrap();
        git.run(root, ["switch", "-q", "main"]).unwrap();
        fs::write(root.join("main.txt"), "main\n").unwrap();
        git.run(root, ["add", "main.txt"]).unwrap();
        git.run(root, ["commit", "-q", "-m", "on main"]).unwrap();
        git.run(root, ["switch", "-q", "feature"]).unwrap();

        let changes = git.base_changes(root, "main").unwrap();
        assert_eq!(
            paths(&changes),
            [
                ("a.txt".into(), ChangeKind::Modified),
                ("wip.txt".into(), ChangeKind::Added),
            ]
        );
    }

    #[test]
    fn sources_list_branches_default_first_and_the_branchs_commits() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        git.run(root, ["branch", "aardvark"]).unwrap();
        git.run(root, ["switch", "-q", "-c", "feature"]).unwrap();
        fs::write(root.join("a.txt"), "changed\n").unwrap();
        git.run(root, ["commit", "-q", "-am", "on the branch"])
            .unwrap();
        let sources = git.sources(root).unwrap();
        assert_eq!(sources.branches, ["main", "aardvark", "feature"]);
        assert_eq!(sources.commits.len(), 1, "only the branch's own");
        assert_eq!(sources.commits[0].subject, "on the branch");
        assert!(sources.commits[0].has_parent);
    }
}
