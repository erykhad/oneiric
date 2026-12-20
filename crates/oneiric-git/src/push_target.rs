//! Where a folder's branch goes when it is pushed: the remote's URL and
//! the branch's name there, so its pull request can be looked up
//! (ADR 0018).

use std::path::Path;

use crate::{Git, GitError};

/// The branch checked out in a folder, and where it is pushed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTarget {
    /// The branch checked out.
    pub branch: String,
    /// Its name on the remote: its upstream's, else the same name (where
    /// a first push puts it).
    pub remote_branch: String,
    /// The URL of the remote it is pushed to, as configured: its
    /// upstream's, else `origin` or the only remote.
    pub remote_url: String,
}

impl Git {
    /// Where the branch checked out in `dir` is pushed; `None` when the
    /// head is detached or there is no remote to push to. Two git calls,
    /// since it is read for every thread on every round of the pull
    /// request monitor: the branch, then every remote's URL and every
    /// branch's upstream from the configuration at once.
    pub fn push_target(&self, dir: &Path) -> Result<Option<PushTarget>, GitError> {
        let out = self.run(dir, ["rev-parse", "--abbrev-ref", "HEAD"])?;
        let branch = String::from_utf8_lossy(&out).trim().to_owned();
        if branch.is_empty() || branch == "HEAD" {
            return Ok(None);
        }
        // Exits 1 when nothing matches: no remote, no upstream.
        let config = self
            .run(
                dir,
                [
                    "config",
                    "-z",
                    "--get-regexp",
                    r"^(remote\..*\.url|branch\..*\.(remote|merge))$",
                ],
            )
            .unwrap_or_default();
        let config = String::from_utf8_lossy(&config);
        let entries: Vec<(&str, &str)> = config
            .split('\0')
            .filter_map(|entry| entry.split_once('\n'))
            .collect();
        let value = |key: &str| {
            entries
                .iter()
                .rev()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| *v)
        };
        let remotes: Vec<&str> = entries
            .iter()
            .filter_map(|(key, _)| key.strip_prefix("remote.")?.strip_suffix(".url"))
            .collect();
        let remote = match value(&format!("branch.{branch}.remote")) {
            Some(remote) => remote,
            None if remotes.contains(&"origin") => "origin",
            None => match remotes[..] {
                [only] => only,
                _ => return Ok(None),
            },
        };
        let Some(remote_url) = value(&format!("remote.{remote}.url")) else {
            // Tracking a local branch (`.`), or a remote with no URL.
            return Ok(None);
        };
        let remote_branch = value(&format!("branch.{branch}.merge"))
            .and_then(|merge| merge.strip_prefix("refs/heads/"))
            .filter(|name| !name.is_empty())
            .unwrap_or(&branch)
            .to_owned();
        Ok(Some(PushTarget {
            remote_url: remote_url.to_owned(),
            remote_branch,
            branch,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn repo(git: &Git) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path();
        git.run(work, ["init", "-q", "-b", "main"]).unwrap();
        git.run(work, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(work, ["config", "user.name", "Test"]).unwrap();
        fs::write(work.join("README.md"), "hello").unwrap();
        git.run(work, ["add", "."]).unwrap();
        git.run(work, ["commit", "-q", "-m", "first"]).unwrap();
        dir
    }

    #[test]
    fn a_new_branch_goes_to_origin_under_its_own_name() {
        let git = Git::find().unwrap();
        let dir = repo(&git);
        let work = dir.path();
        git.run(
            work,
            [
                "remote",
                "add",
                "origin",
                "https://github.com/erykhad/oneiric.git",
            ],
        )
        .unwrap();
        git.run(work, ["switch", "-q", "-c", "oneiric/thread-7"])
            .unwrap();
        assert_eq!(
            git.push_target(work).unwrap(),
            Some(PushTarget {
                branch: "oneiric/thread-7".into(),
                remote_branch: "oneiric/thread-7".into(),
                remote_url: "https://github.com/erykhad/oneiric.git".into(),
            })
        );
    }

    #[test]
    fn a_tracked_branch_goes_where_its_upstream_is() {
        let git = Git::find().unwrap();
        let dir = repo(&git);
        let work = dir.path();
        let fork = dir.path().join("fork.git");
        git.run(
            work,
            ["init", "-q", "--bare", "-b", "main", fork.to_str().unwrap()],
        )
        .unwrap();
        git.run(
            work,
            [
                "remote",
                "add",
                "origin",
                "git@github.com:erykhad/oneiric.git",
            ],
        )
        .unwrap();
        git.run(work, ["remote", "add", "fork", fork.to_str().unwrap()])
            .unwrap();
        git.run(work, ["switch", "-q", "-c", "local-name"]).unwrap();
        git.run(work, ["push", "-q", "-u", "fork", "local-name:remote-name"])
            .unwrap();
        let target = git.push_target(work).unwrap().unwrap();
        assert_eq!(target.branch, "local-name");
        assert_eq!(target.remote_branch, "remote-name");
        assert_eq!(target.remote_url, fork.to_str().unwrap());
    }

    #[test]
    fn a_detached_head_or_no_remote_goes_nowhere() {
        let git = Git::find().unwrap();
        let dir = repo(&git);
        let work = dir.path();
        assert_eq!(git.push_target(work).unwrap(), None, "no remote");
        git.run(work, ["remote", "add", "origin", "https://github.com/o/n"])
            .unwrap();
        git.run(work, ["switch", "-q", "--detach"]).unwrap();
        assert_eq!(git.push_target(work).unwrap(), None, "detached");
    }

    #[test]
    fn a_folder_in_no_repository_is_an_error() {
        let git = Git::find().unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert!(git.push_target(dir.path()).is_err());
    }
}
