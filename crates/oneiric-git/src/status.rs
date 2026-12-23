//! A folder's git status (ADR 0015): its branch, how far it is from its
//! upstream, and each file that differs from its last commit, with how
//! many lines it adds and removes.
//!
//! Read from `git status --porcelain=v2 -z --branch` (made for scripts:
//! stable across versions, paths unquoted) and `git diff --numstat -z
//! HEAD` (the line counts of tracked files); an untracked file's lines are
//! counted by reading it, if it is small and not binary. Both run with
//! `--no-optional-locks`, so reading the status never takes the index lock
//! an agent's own git command may need.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Read as _;
use std::path::Path;

use crate::commits::BranchCommits;
use crate::{Commit, Git, GitError, ORIGIN};

/// The most files a status lists; the rest are only counted
/// ([`RepoStatus::omitted`]), so a folder of untracked output nobody
/// ignored cannot make the status huge.
pub const MAX_FILES: usize = 2_000;

/// The largest untracked file whose lines are counted.
const MAX_COUNTED_BYTES: u64 = 1024 * 1024;

/// What git says of a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// The folder is in no git repository.
    NotARepository,
    Repository(RepoStatus),
}

/// The status of the repository a folder is in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoStatus {
    /// The branch checked out; `None` when the head is detached.
    pub branch: Option<String>,
    /// The branch's upstream, if it has one.
    pub upstream: Option<Upstream>,
    /// Each file that differs from the last commit, by path (relative to
    /// the repository's root, with `/`), at most [`MAX_FILES`].
    pub files: Vec<ChangedFile>,
    /// How many more files differ than `files` lists.
    pub omitted: usize,
    /// The repository's default branch ([`Git::default_branch`]).
    pub default_branch: Option<String>,
    /// Whether it has a remote a branch can be pushed to (ADR 0017).
    pub has_remote: bool,
    /// The commit checked out; `None` before the first commit.
    pub last_commit: Option<Commit>,
    /// The commits `HEAD` reaches, local apart from remote (ADR 0019);
    /// `None` with no commit yet, git's message if reading them failed
    /// (the rest of the status stands).
    pub commits: Option<Box<Result<BranchCommits, String>>>,
}

/// The branch a branch tracks, and how far apart they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    /// As git names it (`origin/main`).
    pub name: String,
    /// Commits on the branch that are not on the upstream.
    pub ahead: u32,
    /// Commits on the upstream that are not on the branch.
    pub behind: u32,
    /// The upstream is configured but no longer exists (deleted on the
    /// remote and pruned); `ahead` and `behind` are then 0.
    pub gone: bool,
}

/// A file that differs from the last commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// Relative to the repository's root, with `/`.
    pub path: String,
    /// Where it was renamed from, for a rename.
    pub from: Option<String>,
    pub kind: ChangeKind,
    /// How many lines it adds and removes, against the last commit; `None`
    /// for a binary file, or one too large to count.
    pub lines: Option<LineCounts>,
    /// Whether its change is in the index, to be committed.
    pub staging: Staging,
}

/// How much of a file's change is staged (in the index).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Staging {
    /// None of it: only in the working tree (or untracked).
    #[default]
    Unstaged,
    /// All of it.
    Staged,
    /// Some: the index differs from the last commit, and the working tree
    /// from the index.
    Partial,
}

impl Staging {
    /// From a porcelain entry's `XY`: the index's change, then the working
    /// tree's, `.` for none.
    fn of(xy: &str) -> Self {
        let mut chars = xy.chars();
        let staged = chars.next().is_some_and(|x| x != '.');
        let unstaged = chars.next().is_some_and(|y| y != '.');
        match (staged, unstaged) {
            (true, false) => Self::Staged,
            (true, true) => Self::Partial,
            (false, _) => Self::Unstaged,
        }
    }
}

/// How a file differs from the last commit, staged or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    Modified,
    /// New and added to the index.
    Added,
    Deleted,
    Renamed,
    /// New and not added to the index.
    Untracked,
    /// Both sides of a merge changed it, and it is not resolved.
    Conflicted,
}

/// Lines added and removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineCounts {
    pub added: u32,
    pub removed: u32,
}

impl Git {
    /// The git status of the folder `dir`: [`Status::NotARepository`] if
    /// it is in no repository, an error if git cannot run there (a folder
    /// that does not exist, git refusing a repository it does not trust).
    /// `fallback` is [`Git::default_branch`]'s.
    pub fn status(&self, dir: &Path, fallback: &str) -> Result<Status, GitError> {
        let porcelain = match self.run(
            dir,
            [
                "--no-optional-locks",
                "status",
                "--porcelain=v2",
                "-z",
                "--branch",
                "--untracked-files=all",
            ],
        ) {
            Ok(out) => out,
            Err(GitError::Failed(message)) if message.contains("not a git repository") => {
                return Ok(Status::NotARepository);
            }
            Err(err) => return Err(err),
        };
        let parsed = parse_porcelain(&porcelain);
        let mut status = parsed.status;
        // A repository with no commit yet has no HEAD to count against.
        let counts = if parsed.initial {
            HashMap::new()
        } else {
            parse_numstat(&self.run(
                dir,
                [
                    OsStr::new("--no-optional-locks"),
                    OsStr::new("diff"),
                    OsStr::new("--numstat"),
                    OsStr::new("-z"),
                    OsStr::new("--no-ext-diff"),
                    OsStr::new("HEAD"),
                    OsStr::new("--"),
                ],
            )?)
        };
        let root = if status
            .files
            .iter()
            .any(|file| file.kind == ChangeKind::Untracked)
        {
            Some(self.root(dir)?)
        } else {
            None
        };
        for file in &mut status.files {
            file.lines = match (file.kind, &root) {
                (ChangeKind::Untracked, Some(root)) => count_lines(&root.join(&file.path)),
                _ => counts.get(&file.path).copied().flatten(),
            };
        }
        status.default_branch = self.default_branch(dir, fallback);
        status.has_remote = self.default_remote(dir)?.is_some();
        // Only the panel's last row needs it: a failure loses that row,
        // not the status. Likewise the history: its failure is shown in
        // its place (ADR 0019).
        if !parsed.initial {
            status.last_commit = self.head_commit(dir).ok();
            status.commits = Some(Box::new(
                self.branch_commits(dir).map_err(|err| err.to_string()),
            ));
        }
        Ok(Status::Repository(status))
    }

    /// The default branch of `dir`'s repository: what `origin/HEAD` names,
    /// else the first there is, here or on `origin`, of `fallback` (the
    /// user's `git.fallbackBranchName`), `main` and `master`. Whatever needs
    /// a default branch asks here, so all agree.
    pub fn default_branch(&self, dir: &Path, fallback: &str) -> Option<String> {
        if let Ok(Some(known)) = self.origin_default(dir)
            && let Some(branch) = known.strip_prefix("origin/")
        {
            return Some(branch.to_owned());
        }
        let there = |name: String| self.is_ref(dir, &name).unwrap_or(false);
        [fallback.trim(), "main", "master"]
            .into_iter()
            .filter(|branch| !branch.is_empty())
            .find(|branch| {
                there(format!("refs/heads/{branch}"))
                    || there(format!("refs/remotes/{ORIGIN}/{branch}"))
            })
            .map(str::to_owned)
    }

    /// The root of the repository `dir` is in.
    fn root(&self, dir: &Path) -> Result<std::path::PathBuf, GitError> {
        let out = self.run(dir, ["rev-parse", "--show-toplevel"])?;
        Ok(String::from_utf8_lossy(&out).trim().into())
    }
}

/// What `git status --porcelain=v2 -z --branch` said.
struct Porcelain {
    status: RepoStatus,
    /// The repository has no commit yet.
    initial: bool,
}

/// Read `git status --porcelain=v2 -z --branch` output. Files are sorted
/// by path and cut at [`MAX_FILES`]; their line counts are left out.
fn parse_porcelain(out: &[u8]) -> Porcelain {
    let mut status = RepoStatus::default();
    let mut initial = false;
    let mut upstream_name = None;
    let mut ahead_behind = None;
    let mut fields = out
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
        .map(String::from_utf8_lossy);
    while let Some(field) = fields.next() {
        let mut file = |kind, path: &str, from, staging| {
            status.files.push(ChangedFile {
                path: path.to_owned(),
                from,
                kind,
                lines: None,
                staging,
            });
        };
        if let Some(header) = field.strip_prefix("# ") {
            match header.split_once(' ') {
                Some(("branch.oid", oid)) => initial = oid == "(initial)",
                Some(("branch.head", head)) if head != "(detached)" => {
                    status.branch = Some(head.to_owned());
                }
                Some(("branch.upstream", name)) => upstream_name = Some(name.to_owned()),
                Some(("branch.ab", counts)) => ahead_behind = parse_ahead_behind(counts),
                _ => {}
            }
        } else if let Some(rest) = field.strip_prefix("1 ") {
            // XY sub mH mI mW hH hI path
            let parts: Vec<&str> = rest.splitn(8, ' ').collect();
            if let [xy, .., path] = parts.as_slice()
                && parts.len() == 8
            {
                file(kind_of(xy), path, None, Staging::of(xy));
            }
        } else if let Some(rest) = field.strip_prefix("2 ") {
            // XY sub mH mI mW hH hI Xscore path, then the original path.
            let parts: Vec<&str> = rest.splitn(9, ' ').collect();
            let from = fields.next().map(|from| from.into_owned());
            if let [xy, .., path] = parts.as_slice()
                && parts.len() == 9
            {
                let kind = if xy.starts_with('C') {
                    ChangeKind::Added
                } else {
                    ChangeKind::Renamed
                };
                let from = (kind == ChangeKind::Renamed).then_some(from).flatten();
                file(kind, path, from, Staging::of(xy));
            }
        } else if let Some(rest) = field.strip_prefix("u ") {
            // XY sub m1 m2 m3 mW h1 h2 h3 path
            let parts: Vec<&str> = rest.splitn(10, ' ').collect();
            if let (10, Some(path)) = (parts.len(), parts.last()) {
                file(ChangeKind::Conflicted, path, None, Staging::Unstaged);
            }
        } else if let Some(path) = field.strip_prefix("? ") {
            file(ChangeKind::Untracked, path, None, Staging::Unstaged);
        }
    }
    status.upstream = upstream_name.map(|name| {
        let (ahead, behind) = ahead_behind.unwrap_or_default();
        Upstream {
            name,
            ahead,
            behind,
            gone: ahead_behind.is_none(),
        }
    });
    status.files.sort_by(|a, b| a.path.cmp(&b.path));
    if status.files.len() > MAX_FILES {
        status.omitted = status.files.len() - MAX_FILES;
        status.files.truncate(MAX_FILES);
    }
    Porcelain { status, initial }
}

/// `+3 -1` as (3, 1).
fn parse_ahead_behind(counts: &str) -> Option<(u32, u32)> {
    let (ahead, behind) = counts.split_once(' ')?;
    Some((
        ahead.strip_prefix('+')?.parse().ok()?,
        behind.strip_prefix('-')?.parse().ok()?,
    ))
}

/// The kind of an ordinary change from its `XY` (index, then worktree).
fn kind_of(xy: &str) -> ChangeKind {
    let mut chars = xy.chars();
    let (x, y) = (chars.next(), chars.next());
    if x == Some('A') {
        ChangeKind::Added
    } else if x == Some('D') || y == Some('D') {
        ChangeKind::Deleted
    } else {
        ChangeKind::Modified
    }
}

/// Read `git diff --numstat -z` output: each path's counts, `None` for a
/// binary file. A rename is keyed by its new path.
pub(crate) fn parse_numstat(out: &[u8]) -> HashMap<String, Option<LineCounts>> {
    let mut counts = HashMap::new();
    let mut fields = out.split(|byte| *byte == 0).map(String::from_utf8_lossy);
    while let Some(field) = fields.next() {
        let mut parts = field.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            // A rename: the old path, then the new one, follow.
            let _from = fields.next();
            match fields.next() {
                Some(to) => to.into_owned(),
                None => continue,
            }
        } else {
            path.to_owned()
        };
        let lines = match (added.parse(), removed.parse()) {
            (Ok(added), Ok(removed)) => Some(LineCounts { added, removed }),
            _ => None,
        };
        counts.insert(path, lines);
    }
    counts
}

/// An untracked file's lines, all added; `None` if it cannot be read, is
/// over [`MAX_COUNTED_BYTES`] or looks binary (it has a NUL byte).
pub(crate) fn count_lines(path: &Path) -> Option<LineCounts> {
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_COUNTED_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_COUNTED_BYTES).read_to_end(&mut bytes).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    let newlines = bytes.iter().filter(|byte| **byte == b'\n').count();
    let unterminated = usize::from(bytes.last().is_some_and(|byte| *byte != b'\n'));
    Some(LineCounts {
        added: u32::try_from(newlines + unterminated).unwrap_or(u32::MAX),
        removed: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git() -> Git {
        Git::find().unwrap()
    }

    /// A repository with two committed files on `main`.
    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let git = git();
        let root = dir.path();
        git.run(root, ["init", "-q", "-b", "main"]).unwrap();
        git.run(root, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(root, ["config", "user.name", "Test"]).unwrap();
        git.run(root, ["config", "core.autocrlf", "false"]).unwrap();
        fs::write(root.join("README.md"), "one\ntwo\nthree\n").unwrap();
        fs::write(root.join("old.txt"), "keep\nthis\ntext\nhere\n").unwrap();
        git.run(root, ["add", "."]).unwrap();
        git.run(root, ["commit", "-q", "-m", "first"]).unwrap();
        dir
    }

    fn repo_status(dir: &Path) -> RepoStatus {
        match git().status(dir, "main").unwrap() {
            Status::Repository(status) => status,
            Status::NotARepository => panic!("not a repository"),
        }
    }

    fn file<'a>(status: &'a RepoStatus, path: &str) -> &'a ChangedFile {
        status
            .files
            .iter()
            .find(|file| file.path == path)
            .unwrap_or_else(|| panic!("{path} not in {:?}", status.files))
    }

    #[test]
    fn a_clean_repository_has_its_branch_and_no_files() {
        let repo = repo();
        let status = repo_status(repo.path());
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(status.upstream, None);
        assert!(status.files.is_empty());
        let last = status.last_commit.unwrap();
        assert_eq!(last.subject, "first");
        assert!(last.sha.len() >= 7, "abbreviated: {}", last.sha);
    }

    #[test]
    fn each_kind_of_change_is_listed_with_its_lines() {
        let repo = repo();
        let root = repo.path();
        let git = git();
        fs::write(root.join("README.md"), "one\n2\nthree\nfour\n").unwrap();
        fs::write(root.join("staged.txt"), "a\nb\n").unwrap();
        git.run(root, ["add", "staged.txt"]).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src").join("new.rs"), "fn main() {}").unwrap();
        git.run(root, ["mv", "old.txt", "renamed.txt"]).unwrap();
        let status = repo_status(root);

        let readme = file(&status, "README.md");
        assert_eq!(readme.kind, ChangeKind::Modified);
        assert_eq!(
            readme.lines,
            Some(LineCounts {
                added: 2,
                removed: 1
            })
        );
        let staged = file(&status, "staged.txt");
        assert_eq!(staged.kind, ChangeKind::Added);
        assert_eq!(
            staged.lines,
            Some(LineCounts {
                added: 2,
                removed: 0
            })
        );
        let untracked = file(&status, "src/new.rs");
        assert_eq!(untracked.kind, ChangeKind::Untracked);
        assert_eq!(
            untracked.lines,
            Some(LineCounts {
                added: 1,
                removed: 0
            }),
            "an untracked file's lines are counted, the last unterminated"
        );
        let renamed = file(&status, "renamed.txt");
        assert_eq!(renamed.kind, ChangeKind::Renamed);
        assert_eq!(renamed.from.as_deref(), Some("old.txt"));
        assert_eq!(
            status
                .files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            ["README.md", "renamed.txt", "src/new.rs", "staged.txt"],
            "sorted by path"
        );
    }

    #[test]
    fn each_file_says_how_much_of_it_is_staged() {
        let repo = repo();
        let root = repo.path();
        fs::write(root.join("README.md"), "one\ntwo\n").unwrap();
        fs::write(root.join("old.txt"), "changed\n").unwrap();
        fs::write(root.join("new.txt"), "new\n").unwrap();
        git().run(root, ["add", "README.md", "old.txt"]).unwrap();
        fs::write(root.join("old.txt"), "changed again\n").unwrap();
        let status = repo_status(root);
        assert_eq!(file(&status, "README.md").staging, Staging::Staged);
        assert_eq!(file(&status, "old.txt").staging, Staging::Partial);
        assert_eq!(file(&status, "new.txt").staging, Staging::Unstaged);
    }

    #[test]
    fn a_deleted_file_counts_its_removed_lines() {
        let repo = repo();
        fs::remove_file(repo.path().join("old.txt")).unwrap();
        let status = repo_status(repo.path());
        let deleted = file(&status, "old.txt");
        assert_eq!(deleted.kind, ChangeKind::Deleted);
        assert_eq!(
            deleted.lines,
            Some(LineCounts {
                added: 0,
                removed: 4
            })
        );
    }

    #[test]
    fn a_binary_file_has_no_line_counts() {
        let repo = repo();
        fs::write(repo.path().join("image.bin"), [0_u8, 1, 2, 0, 3]).unwrap();
        let status = repo_status(repo.path());
        assert_eq!(file(&status, "image.bin").lines, None);
    }

    #[test]
    fn the_upstream_says_how_far_ahead_and_behind() {
        let remote = repo();
        let elsewhere = tempfile::tempdir().unwrap();
        let clone = elsewhere.path().join("clone");
        let git = git();
        git.run(
            elsewhere.path(),
            [
                OsStr::new("clone"),
                OsStr::new("-q"),
                remote.path().as_os_str(),
                clone.as_os_str(),
            ],
        )
        .unwrap();
        for dir in [remote.path(), clone.as_path()] {
            git.run(dir, ["config", "user.email", "test@example.com"])
                .unwrap();
            git.run(dir, ["config", "user.name", "Test"]).unwrap();
        }
        git.run(&clone, ["commit", "-q", "--allow-empty", "-m", "mine"])
            .unwrap();
        git.run(&clone, ["commit", "-q", "--allow-empty", "-m", "mine too"])
            .unwrap();
        git.run(
            remote.path(),
            ["commit", "-q", "--allow-empty", "-m", "theirs"],
        )
        .unwrap();
        git.run(&clone, ["fetch", "-q"]).unwrap();
        let status = repo_status(&clone);
        assert_eq!(
            status.upstream,
            Some(Upstream {
                name: "origin/main".into(),
                ahead: 2,
                behind: 1,
                gone: false,
            })
        );
    }

    /// The git button guards a commit to the default branch and offers a
    /// push only with somewhere to push to.
    #[test]
    fn the_default_branch_and_a_remote_are_known() {
        let alone = repo();
        let status = repo_status(alone.path());
        assert_eq!(status.default_branch.as_deref(), Some("main"));
        assert!(!status.has_remote);

        let elsewhere = tempfile::tempdir().unwrap();
        let clone = elsewhere.path().join("clone");
        git()
            .run(
                elsewhere.path(),
                [
                    OsStr::new("clone"),
                    OsStr::new("-q"),
                    alone.path().as_os_str(),
                    clone.as_os_str(),
                ],
            )
            .unwrap();
        git()
            .run(&clone, ["checkout", "-q", "-b", "feature"])
            .unwrap();
        let status = repo_status(&clone);
        assert_eq!(
            status.default_branch.as_deref(),
            Some("main"),
            "from origin/HEAD"
        );
        assert!(status.has_remote);
    }

    /// Where `origin/HEAD` names none, it is the first there is, here or on
    /// `origin`, of the fallback, `main` and `master`.
    #[test]
    fn the_fallback_is_the_default_branch_where_origin_names_none() {
        let alone = repo();
        let (git, root) = (git(), alone.path());
        let default = |dir: &Path, fallback: &str| git.default_branch(dir, fallback);
        assert_eq!(default(root, "develop").as_deref(), Some("main"));
        git.run(root, ["branch", "develop"]).unwrap();
        git.run(root, ["branch", "master"]).unwrap();
        assert_eq!(default(root, " develop ").as_deref(), Some("develop"));
        // A name, not anything git can resolve to a commit.
        for none in ["", "gone", "develop~0", "-h"] {
            assert_eq!(default(root, none).as_deref(), Some("main"), "{none:?}");
        }
        git.run(root, ["branch", "-m", "main", "trunk"]).unwrap();
        assert_eq!(default(root, "gone").as_deref(), Some("master"));
        let Status::Repository(status) = git.status(root, "develop").unwrap() else {
            panic!("a repository");
        };
        assert_eq!(status.default_branch.as_deref(), Some("develop"));

        // `origin`'s word goes before it; without that, a branch only
        // `origin` has counts too.
        let elsewhere = tempfile::tempdir().unwrap();
        let clone = elsewhere.path().join("clone");
        let args = [
            OsStr::new("clone"),
            OsStr::new("-q"),
            root.as_os_str(),
            clone.as_os_str(),
        ];
        git.run(elsewhere.path(), args).unwrap();
        assert_eq!(default(&clone, "develop").as_deref(), Some("trunk"));
        git.run(&clone, ["remote", "set-head", "origin", "--delete"])
            .unwrap();
        assert_eq!(default(&clone, "develop").as_deref(), Some("develop"));
    }

    #[test]
    fn a_detached_head_has_no_branch() {
        let repo = repo();
        git()
            .run(repo.path(), ["checkout", "-q", "--detach"])
            .unwrap();
        assert_eq!(repo_status(repo.path()).branch, None);
    }

    #[test]
    fn a_repository_with_no_commit_lists_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let git = git();
        git.run(dir.path(), ["init", "-q", "-b", "main"]).unwrap();
        fs::write(dir.path().join("a.txt"), "x\n").unwrap();
        let status = repo_status(dir.path());
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(file(&status, "a.txt").kind, ChangeKind::Untracked);
        assert_eq!(status.last_commit, None);
    }

    #[test]
    fn a_folder_in_no_repository_says_so() {
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(
            git().status(plain.path(), "main").unwrap(),
            Status::NotARepository
        );
    }

    #[test]
    fn a_folder_that_does_not_exist_is_an_error() {
        let plain = tempfile::tempdir().unwrap();
        assert!(git().status(&plain.path().join("gone"), "main").is_err());
    }

    #[test]
    fn porcelain_entries_are_read_field_by_field() {
        let out = b"# branch.oid abc\0# branch.head feature/x\0\
# branch.upstream origin/feature/x\0# branch.ab +0 -3\0\
1 .M N... 100644 100644 100644 a a with space.txt\0\
2 R. N... 100644 100644 100644 a a R100 to.txt\0from.txt\0\
u UU N... 100644 100644 100644 100644 a b c both.txt\0\
? new.txt\0";
        let parsed = parse_porcelain(out);
        assert!(!parsed.initial);
        let status = parsed.status;
        assert_eq!(status.branch.as_deref(), Some("feature/x"));
        assert_eq!(
            status.upstream,
            Some(Upstream {
                name: "origin/feature/x".into(),
                ahead: 0,
                behind: 3,
                gone: false
            })
        );
        let kinds: Vec<(&str, ChangeKind, Option<&str>)> = status
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.kind, f.from.as_deref()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("both.txt", ChangeKind::Conflicted, None),
                ("new.txt", ChangeKind::Untracked, None),
                ("to.txt", ChangeKind::Renamed, Some("from.txt")),
                ("with space.txt", ChangeKind::Modified, None),
            ]
        );
    }

    #[test]
    fn an_upstream_with_no_counts_is_gone() {
        let out = b"# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0";
        let upstream = parse_porcelain(out).status.upstream.unwrap();
        assert!(upstream.gone);
    }

    #[test]
    fn files_past_the_cap_are_only_counted() {
        let out: Vec<u8> = (0..MAX_FILES + 5)
            .flat_map(|n| format!("? f{n:05}\0").into_bytes())
            .collect();
        let status = parse_porcelain(&out).status;
        assert_eq!(status.files.len(), MAX_FILES);
        assert_eq!(status.omitted, 5);
    }

    #[test]
    fn numstat_reads_renames_and_binaries() {
        let out = b"1\t2\ta.txt\0-\t-\timg.png\x003\t0\t\0old.txt\0new.txt\0";
        let counts = parse_numstat(out);
        assert_eq!(
            counts.get("a.txt"),
            Some(&Some(LineCounts {
                added: 1,
                removed: 2
            }))
        );
        assert_eq!(counts.get("img.png"), Some(&None));
        assert_eq!(
            counts.get("new.txt"),
            Some(&Some(LineCounts {
                added: 3,
                removed: 0
            }))
        );
    }
}
