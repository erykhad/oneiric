//! A thread's turn snapshots, and the changes of a source other than the
//! working tree: a branch's (against a base), one commit's, or one
//! turn's (ADR 0018).
//!
//! A snapshot is the working tree as a git tree object, made as T3 Code
//! makes its checkpoints: the user's index copied to a scratch index (so
//! git's stat cache keeps it fast), every change under the thread's folder
//! staged into it (untracked files too, ignored ones not; nothing outside
//! the folder, in case the folder sits inside a larger repository such as
//! a home folder's), `git write-tree`, and the tree pinned under a ref of
//! the thread's own (`refs/oneiric/threads/<id>/turns/<n>/{start,end}`).
//! The user's index, branches and history are never touched; the refs
//! keep the trees from git's garbage collection until the thread is
//! deleted. A branch's changes are read without writing anything.
//!
//! Needs git 2.31 or newer (`--path-format=absolute`,
//! `--diff-merges=first-parent`).

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::status::{MAX_FILES, count_lines, parse_numstat};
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

/// The most commits and branches [`Git::sources`] lists: a menu, not a
/// long list. Branches go most recently committed to first.
pub const MAX_COMMITS: usize = 50;
pub const MAX_BRANCHES: usize = 100;

/// How old a scratch index left by a snapshot that never finished (the
/// daemon died mid-way) must be before the next snapshot removes it.
const STALE_SCRATCH: std::time::Duration = std::time::Duration::from_secs(3600);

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
        let out = self.run(dir, ["for-each-ref", "--format=delete %(refname)", &prefix])?;
        if out.iter().all(u8::is_ascii_whitespace) {
            return Ok(());
        }
        // One git for all of them.
        self.run_with(dir, ["update-ref", "--stdin"], &[], Some(&out), &[0])
            .map(drop)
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

    /// Put the files that changed while thread `thread`'s turn `turn` ran
    /// back as its start snapshot has them: changed and deleted ones
    /// restored, added ones removed. Nothing is touched if one of them was
    /// changed again since the turn ended, or if a snapshot cannot tell
    /// what the turn did to it (what git ignores changed, or it is another
    /// repository), so no other work is lost; nor are the index, branches
    /// and history. Files that are as they were already (put back by hand,
    /// or by an undo that was cut short) stay. Returns how many went back.
    pub fn undo_turn(&self, dir: &Path, thread: u64, turn: u64) -> Result<u64, GitError> {
        let start = turn_ref(thread, turn, TurnPoint::Start);
        let end = turn_ref(thread, turn, TurnPoint::End);
        for refname in [&start, &end] {
            self.run(dir, ["rev-parse", "--verify", "--quiet", refname])
                .map_err(|_| {
                    GitError::Failed(
                        "The files as they were around this turn were not recorded.".into(),
                    )
                })?;
        }
        let changed = self.tree_diff(dir, &start, &end)?;
        // A snapshot leaves out what git ignores, so once that changed, a
        // file may be in only one of the two without the turn touching it.
        if changed
            .iter()
            .any(|file| file.path.rsplit('/').next() == Some(".gitignore"))
        {
            return Err(refused(
                "it changed what git ignores, so its files cannot be told from yours",
            ));
        }
        if let Some(repository) = changed.iter().find(|file| file.is_repository()) {
            return Err(refused(&format!(
                "{} is a repository of its own",
                repository.path
            )));
        }
        let now = self.working_tree(dir)?;
        let paths = |files: Vec<TreeChange>| -> HashSet<String> {
            files.into_iter().map(|file| file.path).collect()
        };
        let since_start = paths(self.tree_diff(dir, &start, &now)?);
        let since_end = paths(self.tree_diff(dir, &end, &now)?);
        let left: Vec<&TreeChange> = changed
            .iter()
            .filter(|file| since_start.contains(&file.path))
            .collect();
        // Trees name files from the repository's top.
        let top = self.run(dir, ["rev-parse", "--show-toplevel"])?;
        let top = PathBuf::from(String::from_utf8_lossy(&top).trim());
        let later: Vec<String> = left
            .iter()
            .filter(|file| {
                since_end.contains(&file.path)
                    // One the turn deleted that is there again, though git
                    // ignores it now.
                    || (file.deleted() && fs::symlink_metadata(top.join(&file.path)).is_ok())
            })
            .map(|file| file.path.clone())
            .collect();
        if !later.is_empty() {
            return Err(GitError::Failed(format!(
                "Changed again since this turn, so nothing was undone: {}",
                listed(&later)
            )));
        }
        let (added, before): (Vec<&TreeChange>, Vec<&TreeChange>) =
            left.iter().copied().partition(|file| file.added());
        // One git ignores may have been there before the turn, unseen.
        if !added.is_empty() {
            let args = ["check-ignore", "--no-index", "-z", "--stdin"];
            let ignored = self.run_with(&top, args, &[], Some(&pathspecs(&added)), &[0, 1])?;
            let ignored: Vec<String> = ignored
                .split(|byte| *byte == 0)
                .filter(|path| !path.is_empty())
                .map(|path| String::from_utf8_lossy(path).into_owned())
                .collect();
            if !ignored.is_empty() {
                return Err(refused(&format!(
                    "git ignores {}, so it may have been there before",
                    listed(&ignored)
                )));
            }
        }
        // First, so what the turn put in a deleted file's or folder's place
        // is out of the way.
        for file in &added {
            let path = top.join(&file.path);
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(GitError::Failed(format!(
                        "Could not remove {}: {err}. Undo it again to go on.",
                        file.path
                    )));
                }
            }
            // The folders it was made in, as far as they are empty now.
            let mut folder = path.parent();
            while let Some(empty) = folder.filter(|folder| *folder != top)
                && fs::remove_dir(empty).is_ok()
            {
                folder = empty.parent();
            }
        }
        if !before.is_empty() {
            let source = format!("--source={start}");
            let args = [
                "--literal-pathspecs",
                "restore",
                &source,
                "--worktree",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ];
            self.run_with(&top, args, &[], Some(&pathspecs(&before)), &[0])?;
        }
        Ok(u64::try_from(left.len()).unwrap_or(u64::MAX))
    }

    /// The files that differ between trees `from` and `to`.
    fn tree_diff(&self, dir: &Path, from: &str, to: &str) -> Result<Vec<TreeChange>, GitError> {
        let args = ["diff-tree", "-r", "--no-renames", "--raw", "-z", from, to];
        Ok(parse_raw(&self.run(dir, args)?))
    }

    /// Every file under `dir` git would keep: tracked, or untracked and
    /// not ignored, relative to `dir` with `/` separators, sorted.
    pub fn files(&self, dir: &Path) -> Result<Vec<String>, GitError> {
        let args = [
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ];
        let out = self.run(dir, args)?;
        let mut files: Vec<String> = out
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect();
        files.sort_unstable();
        // An unmerged file is listed once per side.
        files.dedup();
        Ok(files)
    }

    /// What commit `sha` changed against its parent (everything, for a
    /// first commit).
    pub fn commit_changes(&self, dir: &Path, sha: &str) -> Result<FileChanges, GitError> {
        let sha = not_an_option(sha)?;
        // A merge against its first parent: what it brought in.
        self.tree_changes(dir, &["--diff-merges=first-parent", "--root", sha])
    }

    /// What differs between where the checked-out branch left `base` (their
    /// merge base) and the working tree, untracked files under `dir`
    /// included, as Zed's branch mode shows it. Writes nothing.
    pub fn base_changes(&self, dir: &Path, base: &str) -> Result<FileChanges, GitError> {
        let base = not_an_option(base)?;
        let out = self.run(dir, ["merge-base", base, "HEAD"])?;
        let merge_base = String::from_utf8_lossy(&out).trim().to_owned();
        let diff = |format: &str| {
            self.run(
                dir,
                [
                    "diff",
                    "--no-ext-diff",
                    "-M",
                    "-z",
                    format,
                    &merge_base,
                    "--",
                    ":/",
                ],
            )
        };
        let counts = parse_numstat(&diff("--numstat")?);
        let mut files = parse_name_status(&diff("--name-status")?);
        for file in &mut files {
            file.lines = counts.get(&file.path).copied().flatten();
        }
        let out = self.run(
            dir,
            [
                "ls-files",
                "--others",
                "--exclude-standard",
                "--full-name",
                "-z",
            ],
        )?;
        let root = self.run(dir, ["rev-parse", "--show-toplevel"])?;
        let root = PathBuf::from(String::from_utf8_lossy(&root).trim());
        for path in out.split(|byte| *byte == 0).filter(|path| !path.is_empty()) {
            let path = String::from_utf8_lossy(path).into_owned();
            files.push(ChangedFile {
                lines: count_lines(&root.join(&path)),
                path,
                from: None,
                kind: ChangeKind::Added,
                staging: Staging::Unstaged,
            });
        }
        Ok(capped(files))
    }

    /// The branches (the default first, then local ones, then remote
    /// ones) and the checked-out branch's commits: those not on the
    /// default branch, or, on it, the latest, at most [`MAX_COMMITS`].
    /// `fallback` is [`Git::default_branch`]'s.
    pub fn sources(&self, dir: &Path, fallback: &str) -> Result<Sources, GitError> {
        let out = self.run(
            dir,
            [
                "for-each-ref",
                "--sort=-committerdate",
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
        let default = self.default_branch(dir, fallback).and_then(|default| {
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
        // Since the branch checked out is only what is uncommitted.
        branches.retain(|name| Some(name) != current.as_ref());
        branches.truncate(MAX_BRANCHES);
        let range = match (&default, &current) {
            (Some(default), Some(current))
                if default != current && default != &format!("origin/{current}") =>
            {
                format!("{default}..HEAD")
            }
            _ => "HEAD".to_owned(),
        };
        let max = format!("--max-count={MAX_COMMITS}");
        let commits = match self.run(
            dir,
            ["log", &max, "-z", "--format=%h%x1f%s%x1f%p", &range, "--"],
        ) {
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
        // Only what is under `dir`. A file another process holds open (a
        // dev server's log, a database) is skipped, not the whole
        // snapshot: git exits 1 then. Anything else it refuses (128) fails
        // the snapshot, rather than keep the index as it was.
        self.run_with(
            dir,
            ["add", "-A", "--ignore-errors", "--", "."],
            &env,
            None,
            &[0, 1],
        )?;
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
        Ok(capped(files))
    }
}

/// `paths` in a line: the first three, and how many more there are.
fn listed(paths: &[String]) -> String {
    let shown = paths.iter().take(3).map(String::as_str).collect::<Vec<_>>();
    match paths.len() - shown.len() {
        0 => shown.join(", "),
        more => format!("{} and {more} more", shown.join(", ")),
    }
}

/// Why a turn is not undone, nothing touched.
fn refused(why: &str) -> GitError {
    GitError::Failed(format!("This turn cannot be undone: {why}."))
}

/// The paths of `files` as git reads them from its input, each ended by a
/// NUL.
fn pathspecs(files: &[&TreeChange]) -> Vec<u8> {
    files
        .iter()
        .flat_map(|file| file.path.bytes().chain([0]))
        .collect()
}

/// A file that differs between two trees, with its mode in each.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TreeChange {
    path: String,
    old_mode: String,
    new_mode: String,
}

/// The mode git gives a file that is not in a tree, and a repository
/// inside another.
const NO_FILE: &str = "000000";
const REPOSITORY: &str = "160000";

impl TreeChange {
    fn added(&self) -> bool {
        self.old_mode == NO_FILE
    }

    fn deleted(&self) -> bool {
        self.new_mode == NO_FILE
    }

    fn is_repository(&self) -> bool {
        self.old_mode == REPOSITORY || self.new_mode == REPOSITORY
    }
}

/// `git diff-tree --raw -z`'s records: `:<mode> <mode> <sha> <sha> <status>`,
/// then the path.
fn parse_raw(out: &[u8]) -> Vec<TreeChange> {
    let mut fields = out
        .split(|byte| *byte == 0)
        .map(|field| String::from_utf8_lossy(field).into_owned());
    let mut files = Vec::new();
    while let Some(record) = fields.next() {
        let Some(modes) = record.strip_prefix(':') else {
            continue;
        };
        let mut modes = modes.split(' ');
        let (Some(old), Some(new), Some(path)) = (modes.next(), modes.next(), fields.next()) else {
            break;
        };
        files.push(TreeChange {
            path,
            old_mode: old.to_owned(),
            new_mode: new.to_owned(),
        });
    }
    files
}

/// `files` sorted by path and cut at [`MAX_FILES`].
fn capped(mut files: Vec<ChangedFile>) -> FileChanges {
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let omitted = files.len().saturating_sub(MAX_FILES);
    files.truncate(MAX_FILES);
    FileChanges { files, omitted }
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
        remove_stale_scratches(&common);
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

/// Remove scratch indexes that snapshots which never finished left in the
/// git folder `common`, once they are [`STALE_SCRATCH`] old.
fn remove_stale_scratches(common: &Path) {
    let Ok(entries) = fs::read_dir(common) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry
            .file_name()
            .to_string_lossy()
            .starts_with("oneiric-snapshot-index-")
            && entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age > STALE_SCRATCH);
        if stale {
            let _ = fs::remove_file(entry.path());
        }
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
    fn undoing_a_turn_puts_its_files_back_and_leaves_the_rest() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        fs::write(root.join("mine.txt"), "uncommitted\n").unwrap();
        fs::write(root.join("gone.txt"), "still here\n").unwrap();
        let a_before = fs::read_to_string(root.join("a.txt")).unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::Start))
            .unwrap();
        fs::write(root.join("a.txt"), "the turn's\n").unwrap();
        fs::create_dir_all(root.join("made/by")).unwrap();
        fs::write(root.join("made/by/it [1].txt"), "new\n").unwrap();
        fs::remove_file(root.join("gone.txt")).unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::End)).unwrap();
        // Work of the user's own on another file since.
        fs::write(root.join("mine.txt"), "more of mine\n").unwrap();

        assert_eq!(git.undo_turn(root, 4, 1).unwrap(), 3);
        let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
        assert_eq!(
            read("a.txt").replace("\r\n", "\n"),
            a_before.replace("\r\n", "\n")
        );
        assert_eq!(read("gone.txt").replace("\r\n", "\n"), "still here\n");
        assert_eq!(read("mine.txt"), "more of mine\n");
        assert!(!root.join("made").exists());
    }

    #[test]
    fn a_turn_whose_file_changed_since_is_not_undone_at_all() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::Start))
            .unwrap();
        fs::write(root.join("a.txt"), "the turn's\n").unwrap();
        fs::write(root.join("new.txt"), "new\n").unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::End)).unwrap();
        fs::write(root.join("a.txt"), "mine since\n").unwrap();

        let refused = git.undo_turn(root, 4, 1).unwrap_err().to_string();
        assert!(refused.contains("a.txt"), "{refused}");
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "mine since\n"
        );
        assert!(root.join("new.txt").exists());
        let unknown = git.undo_turn(root, 4, 2).unwrap_err().to_string();
        assert!(unknown.contains("not recorded"), "{unknown}");
    }

    /// What git ignores is in neither snapshot, so a turn that changed that
    /// seems to add or delete the user's own files.
    #[test]
    fn a_turn_that_changed_what_git_ignores_is_not_undone() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        fs::write(root.join(".gitignore"), ".env\n").unwrap();
        fs::write(root.join(".env"), "KEY=mine\n").unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::Start))
            .unwrap();
        fs::write(root.join(".gitignore"), "").unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::End)).unwrap();
        let refused = git.undo_turn(root, 4, 1).unwrap_err().to_string();
        assert!(refused.contains("what git ignores"), "{refused}");
        assert_eq!(fs::read_to_string(root.join(".env")).unwrap(), "KEY=mine\n");
    }

    /// The same with the rules left alone: a file staged though ignored,
    /// and one the turn deleted that is there again and ignored since.
    #[test]
    fn a_file_git_ignores_is_never_removed_or_written_over() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        let exclude = root.join(".git/info/exclude");
        fs::create_dir_all(exclude.parent().unwrap()).unwrap();
        fs::write(&exclude, "secret.txt\n").unwrap();
        fs::write(root.join("secret.txt"), "mine\n").unwrap();
        fs::write(root.join("notes.txt"), "old\n").unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::Start))
            .unwrap();
        git.run(root, ["add", "--force", "secret.txt"]).unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::End)).unwrap();
        let refused = git.undo_turn(root, 4, 1).unwrap_err().to_string();
        assert!(refused.contains("secret.txt"), "{refused}");
        assert!(root.join("secret.txt").exists());

        git.snapshot(root, &turn_ref(4, 2, TurnPoint::Start))
            .unwrap();
        fs::remove_file(root.join("notes.txt")).unwrap();
        git.snapshot(root, &turn_ref(4, 2, TurnPoint::End)).unwrap();
        fs::write(&exclude, "secret.txt\nnotes.txt\n").unwrap();
        fs::write(root.join("notes.txt"), "written since\n").unwrap();
        let refused = git.undo_turn(root, 4, 2).unwrap_err().to_string();
        assert!(refused.contains("notes.txt"), "{refused}");
        assert_eq!(
            fs::read_to_string(root.join("notes.txt")).unwrap(),
            "written since\n"
        );
    }

    /// A repository the turn cloned cannot be put back or removed: refused
    /// before anything is touched.
    #[test]
    fn a_turn_that_made_a_repository_is_not_undone_by_half() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::Start))
            .unwrap();
        fs::write(root.join("a.txt"), "the turn's\n").unwrap();
        let inner = root.join("cloned");
        fs::create_dir_all(&inner).unwrap();
        git.run(&inner, ["init", "--quiet"]).unwrap();
        fs::write(inner.join("x"), "x").unwrap();
        git.run(&inner, ["add", "x"]).unwrap();
        git.run(
            &inner,
            [
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "--quiet",
                "-m",
                "x",
            ],
        )
        .unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::End)).unwrap();
        let refused = git.undo_turn(root, 4, 1).unwrap_err().to_string();
        assert!(refused.contains("cloned"), "{refused}");
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "the turn's\n"
        );
    }

    /// An undo cut short goes on: what is back already is not "changed
    /// again". A file the turn put where a folder was makes way for it.
    #[test]
    fn an_undo_cut_short_can_be_run_again() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        fs::create_dir_all(root.join("kept")).unwrap();
        fs::write(root.join("kept/in.txt"), "in\n").unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::Start))
            .unwrap();
        fs::remove_dir_all(root.join("kept")).unwrap();
        fs::write(root.join("kept"), "a file now\n").unwrap();
        fs::write(root.join("made.txt"), "new\n").unwrap();
        git.snapshot(root, &turn_ref(4, 1, TurnPoint::End)).unwrap();
        fs::remove_file(root.join("made.txt")).unwrap();

        assert_eq!(git.undo_turn(root, 4, 1).unwrap(), 2);
        let back = fs::read_to_string(root.join("kept/in.txt")).unwrap();
        assert_eq!(back.replace("\r\n", "\n"), "in\n");
        assert_eq!(git.undo_turn(root, 4, 1).unwrap(), 0, "nothing left");
    }

    #[test]
    fn the_files_listed_are_the_ones_git_would_keep() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        fs::write(root.join(".gitignore"), "out/\n").unwrap();
        fs::create_dir_all(root.join("out")).unwrap();
        fs::write(root.join("out/built.txt"), "x").unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/new.rs"), "x").unwrap();
        assert_eq!(
            git.files(root).unwrap(),
            [".gitignore", "a.txt", "src/new.rs"]
        );
        assert_eq!(git.files(&root.join("src")).unwrap(), ["new.rs"]);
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
        // A file named like a revision does not confuse the log.
        fs::write(root.join("HEAD"), "not a revision\n").unwrap();
        let sources = git.sources(root, "main").unwrap();
        assert_eq!(
            sources.branches,
            ["main", "aardvark"],
            "the default first; the branch checked out is left out"
        );
        assert_eq!(sources.commits.len(), 1, "only the branch's own");
        assert_eq!(sources.commits[0].subject, "on the branch");
        assert!(sources.commits[0].has_parent);
    }

    /// A clone whose default branch is only on the remote: it comes first,
    /// as `origin/main`, the branch's commits count from it, and the
    /// remote's `HEAD` is not a branch.
    #[test]
    fn a_default_branch_only_on_the_remote_comes_first() {
        let origin = repo();
        let git = git();
        let clone = tempfile::tempdir().unwrap();
        let work = clone.path().join("work");
        git.run(
            clone.path(),
            [
                OsStr::new("clone"),
                OsStr::new("-q"),
                origin.path().as_os_str(),
                work.as_os_str(),
            ],
        )
        .unwrap();
        git.run(&work, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(&work, ["config", "user.name", "Test"]).unwrap();
        git.run(&work, ["switch", "-q", "-c", "feature"]).unwrap();
        git.run(&work, ["branch", "-D", "main"]).unwrap();
        fs::write(work.join("a.txt"), "changed\n").unwrap();
        git.run(&work, ["commit", "-q", "-am", "on the branch"])
            .unwrap();
        let sources = git.sources(&work, "main").unwrap();
        assert_eq!(sources.branches, ["origin/main"]);
        assert_eq!(sources.commits.len(), 1);
        // The user's fallback, where `origin` names none.
        git.run(&work, ["remote", "set-head", "origin", "--delete"])
            .unwrap();
        git.run(&work, ["branch", "develop"]).unwrap();
        let sources = git.sources(&work, "develop").unwrap();
        assert_eq!(sources.branches, ["develop", "origin/main"]);
        assert!(sources.commits.is_empty(), "none that develop has not");
    }

    /// A worktree's snapshot uses its own index, and its refs land in the
    /// shared repository.
    #[test]
    fn a_worktree_is_snapshotted_into_the_shared_repository() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        let wt_dir = tempfile::tempdir().unwrap();
        let wt = wt_dir.path().join("wt");
        git.run(
            root,
            [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("-q"),
                OsStr::new("-b"),
                OsStr::new("thread-9"),
                wt.as_os_str(),
            ],
        )
        .unwrap();
        git.snapshot(&wt, &turn_ref(9, 1, TurnPoint::Start))
            .unwrap();
        fs::write(wt.join("new.txt"), "new\n").unwrap();
        git.snapshot(&wt, &turn_ref(9, 1, TurnPoint::End)).unwrap();
        assert_eq!(
            git.snapshotted_turns(root, 9).unwrap(),
            [1],
            "seen from the main checkout"
        );
        assert_eq!(
            paths(&git.turn_changes(root, 9, 1).unwrap()),
            [("new.txt".into(), ChangeKind::Added)]
        );
        git.drop_snapshots(root, 9).unwrap();
        assert!(git.snapshotted_turns(&wt, 9).unwrap().is_empty());
    }

    /// A project in a folder of a larger repository (a home folder's):
    /// nothing outside the folder goes into a snapshot.
    #[test]
    fn only_the_threads_folder_is_snapshotted() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        fs::write(root.join("private.pdf"), "not the project's\n").unwrap();
        git.snapshot(&project, &turn_ref(5, 1, TurnPoint::Start))
            .unwrap();
        fs::write(project.join("main.rs"), "fn main() {}\n").unwrap();
        fs::write(root.join("later.txt"), "nor this\n").unwrap();
        git.snapshot(&project, &turn_ref(5, 1, TurnPoint::End))
            .unwrap();
        assert_eq!(
            paths(&git.turn_changes(&project, 5, 1).unwrap()),
            [("project/main.rs".into(), ChangeKind::Added)]
        );
        let tree = git
            .run(
                root,
                [
                    "ls-tree",
                    "-r",
                    "--name-only",
                    &turn_ref(5, 1, TurnPoint::End),
                ],
            )
            .unwrap();
        assert!(!String::from_utf8_lossy(&tree).contains("private.pdf"));
    }

    /// A refusal that is not a skipped file fails the snapshot, rather
    /// than keep the index as it was.
    #[test]
    fn a_snapshot_git_refuses_fails() {
        let repo = repo();
        let git = git();
        let root = repo.path();
        git.run(root, ["config", "core.autocrlf", "true"]).unwrap();
        git.run(root, ["config", "core.safecrlf", "true"]).unwrap();
        fs::write(root.join("lf.txt"), "one\ntwo\n").unwrap();
        assert!(
            git.snapshot(root, &turn_ref(6, 1, TurnPoint::Start))
                .is_err()
        );
        assert!(git.snapshotted_turns(root, 6).unwrap().is_empty());
    }
}
