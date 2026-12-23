//! Fetching while nobody asked for it (ADR 0031): which remotes keep a
//! folder's counts true, and a fetch that asks nobody anything and leaves
//! no trace but the refs it moved.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::{Git, GitError, ORIGIN};

/// How long one background fetch of one remote may take. Git actions in the
/// repository wait for it, so a server that does not answer cannot hold
/// them up for longer.
const LIMIT: Duration = Duration::from_secs(60);

/// How a background fetch went.
#[derive(Debug)]
pub struct BackgroundFetch {
    /// A remote's branch, or a tag, is not what it was.
    pub changed: bool,
    /// The remotes that could not be fetched, each with git's words.
    pub failed: Vec<(String, GitError)>,
}

impl Git {
    /// The folder that holds what `dir`'s repository shares between its
    /// worktrees, its refs among it: the same for each of them.
    pub fn common_dir(&self, dir: &Path) -> Result<PathBuf, GitError> {
        let out = self.run(
            dir,
            ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let path = PathBuf::from(String::from_utf8_lossy(&out).trim());
        // One spelling, whichever worktree is asked.
        Ok(std::fs::canonicalize(&path).unwrap_or(path))
    }

    /// The remotes `dir`'s ahead and behind counts and its "remote" commits
    /// depend on, as Zed's auto fetch has them: the default branch's (see
    /// [`Git::default_branch`] for `fallback`) and the checked-out branch's
    /// upstream's. None twice, and none that is only a URL or this
    /// repository itself: fetching those moves no ref.
    pub fn remotes_to_follow(&self, dir: &Path, fallback: &str) -> Result<Vec<String>, GitError> {
        let out = self.run(dir, ["remote"])?;
        let out = String::from_utf8_lossy(&out);
        let remotes: Vec<&str> = out.lines().map(str::trim).collect();
        let upstream_of = |branch: &str| {
            let out = self
                .run(dir, ["config", "--get", &format!("branch.{branch}.remote")])
                .ok()?;
            Some(String::from_utf8_lossy(&out).trim().to_owned())
        };
        let default = self.default_branch(dir, fallback).and_then(|branch| {
            match self.is_ref(dir, &format!("refs/remotes/{ORIGIN}/{branch}")) {
                Ok(true) => Some(ORIGIN.to_owned()),
                _ => upstream_of(&branch),
            }
        });
        let current = self
            .run(dir, ["symbolic-ref", "--quiet", "--short", "HEAD"])
            .ok()
            .and_then(|out| upstream_of(String::from_utf8_lossy(&out).trim()));
        let mut found: Vec<String> = Vec::new();
        for remote in [default, current].into_iter().flatten() {
            if remotes.contains(&remote.as_str()) && !found.contains(&remote) {
                found.push(remote);
            }
        }
        Ok(found)
    }

    /// Fetch `remotes` one after the other in `dir`'s repository, without
    /// ever asking anyone anything: no password, passphrase or host key, no
    /// window of a credential helper. `FETCH_HEAD` stays the user's (and
    /// their agents'), and tidying up the repository is left to the git
    /// they run themselves.
    pub fn fetch_in_background(
        &self,
        dir: &Path,
        remotes: &[String],
    ) -> Result<BackgroundFetch, GitError> {
        let before = self.fetched_refs(dir)?;
        let ssh = self.batch_ssh(dir);
        let env = [
            // Set to nothing, it also stands before `core.askPass` and
            // `SSH_ASKPASS`; `run` turns the terminal prompt off.
            ("GIT_ASKPASS", OsStr::new("")),
            // Git Credential Manager's windows.
            ("GCM_INTERACTIVE", OsStr::new("never")),
            ("GIT_SSH_COMMAND", OsStr::new(&ssh)),
            ("SSH_ASKPASS_REQUIRE", OsStr::new("never")),
        ];
        let mut failed = Vec::new();
        for remote in remotes {
            let args = [
                "fetch",
                "--quiet",
                "--no-write-fetch-head",
                "--no-auto-maintenance",
                "--",
                remote,
            ];
            if let Err(err) = self.run_within(dir, args, &env, LIMIT) {
                failed.push((remote.clone(), err));
            }
        }
        Ok(BackgroundFetch {
            changed: self.fetched_refs(dir)? != before,
            failed,
        })
    }

    /// Every ref a fetch moves, and to where.
    fn fetched_refs(&self, dir: &Path) -> Result<Vec<u8>, GitError> {
        self.run(
            dir,
            [
                "for-each-ref",
                "--format=%(objectname) %(refname) %(symref)",
                "refs/remotes",
                "refs/tags",
            ],
        )
    }

    /// The user's own ssh for `dir`'s repository, found in the order git
    /// does, told never to ask.
    fn batch_ssh(&self, dir: &Path) -> String {
        let given = |name: &str| {
            let value = std::env::var(name).ok()?;
            (!value.trim().is_empty()).then_some(value)
        };
        let configured = || {
            let out = self.run(dir, ["config", "--get", "core.sshCommand"]).ok()?;
            let command = String::from_utf8_lossy(&out).trim().to_owned();
            (!command.is_empty()).then_some(command)
        };
        // A program, not a command line as the others are.
        let program = || Some(format!("'{}'", given("GIT_SSH")?.replace('\'', r"'\''")));
        never_asking(
            &given("GIT_SSH_COMMAND")
                .or_else(configured)
                .or_else(program)
                .unwrap_or_else(|| "ssh".to_owned()),
        )
    }
}

/// `ssh`, a command line that starts OpenSSH or PuTTY's plink, with the
/// option that makes it fail where it would ask.
fn never_asking(ssh: &str) -> String {
    let option = if ssh.to_lowercase().contains("plink") {
        "-batch"
    } else {
        "-o BatchMode=yes"
    };
    format!("{ssh} {option}")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Read as _, Write as _};

    use super::*;

    fn run(git: &Git, dir: &Path, args: &[&str]) -> String {
        String::from_utf8(git.run(dir, args).unwrap())
            .unwrap()
            .trim()
            .to_owned()
    }

    fn identity(git: &Git, dir: &Path) {
        run(git, dir, &["config", "user.email", "test@example.com"]);
        run(git, dir, &["config", "user.name", "Test"]);
    }

    fn commit(git: &Git, dir: &Path, message: &str) {
        run(git, dir, &["commit", "-q", "--allow-empty", "-m", message]);
    }

    /// Bare repositories `origin.git` and `fork.git` with `main`, `seed`
    /// that pushes to them, and `work`, a clone of `origin.git` with the
    /// remote `fork` too.
    struct Repos {
        dir: tempfile::TempDir,
        git: Git,
    }

    impl Repos {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let git = Git::find().unwrap();
            let root = dir.path();
            run(&git, root, &["init", "-q", "-b", "main", "seed"]);
            let repos = Self { dir, git };
            let seed = repos.at("seed");
            identity(&repos.git, &seed);
            commit(&repos.git, &seed, "first");
            for name in ["origin", "fork"] {
                let bare = format!("{name}.git");
                let init = ["init", "-q", "--bare", "-b", "main", &bare];
                run(&repos.git, repos.dir.path(), &init);
                let url = repos.at(&bare);
                let add = ["remote", "add", name, url.to_str().unwrap()];
                run(&repos.git, &seed, &add);
                run(&repos.git, &seed, &["push", "-q", name, "main"]);
            }
            let clone = ["clone", "-q", "origin.git", "work"];
            run(&repos.git, repos.dir.path(), &clone);
            let work = repos.at("work");
            identity(&repos.git, &work);
            let fork = repos.at("fork.git");
            let add = ["remote", "add", "fork", fork.to_str().unwrap()];
            run(&repos.git, &work, &add);
            repos
        }

        fn at(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn follow(&self) -> Vec<String> {
            self.git
                .remotes_to_follow(&self.at("work"), "main")
                .unwrap()
        }
    }

    #[test]
    fn a_repositorys_worktrees_share_its_common_folder() {
        let repos = Repos::new();
        let work = repos.at("work");
        let add = ["worktree", "add", "-q", "-b", "side", "../side"];
        run(&repos.git, &work, &add);
        let common = repos.git.common_dir(&work).unwrap();
        assert_eq!(repos.git.common_dir(&repos.at("side")).unwrap(), common);
        assert_ne!(repos.git.common_dir(&repos.at("seed")).unwrap(), common);
        assert!(repos.git.common_dir(repos.dir.path()).is_err());
    }

    #[test]
    fn the_default_branchs_remote_and_the_upstreams_are_followed() {
        let repos = Repos::new();
        let (git, work) = (&repos.git, repos.at("work"));
        assert_eq!(repos.follow(), ["origin"], "both, once");
        run(git, &work, &["fetch", "-q", "fork"]);
        let switch = ["switch", "-q", "-c", "topic", "--track", "fork/main"];
        run(git, &work, &switch);
        assert_eq!(repos.follow(), ["origin", "fork"]);
        // A branch of this repository, and a URL, are no remotes.
        run(git, &work, &["config", "branch.topic.remote", "."]);
        assert_eq!(repos.follow(), ["origin"]);
        let url = "https://example.invalid/x.git";
        run(git, &work, &["config", "branch.topic.remote", url]);
        assert_eq!(repos.follow(), ["origin"]);
        // On no branch, the default branch's alone.
        run(git, &work, &["switch", "-q", "--detach"]);
        assert_eq!(repos.follow(), ["origin"]);
        assert!(
            git.remotes_to_follow(&repos.at("origin.git"), "main")
                .unwrap()
                .is_empty()
        );
    }

    /// With no `origin/HEAD`, the default branch is followed where it is
    /// pushed.
    #[test]
    fn a_default_branch_origin_does_not_have_is_followed_upstream() {
        let repos = Repos::new();
        let (git, work) = (&repos.git, repos.at("work"));
        run(git, &work, &["fetch", "-q", "fork"]);
        let track = ["branch", "-q", "trunk", "--track", "fork/main"];
        run(git, &work, &track);
        run(git, &work, &["remote", "set-head", "origin", "--delete"]);
        let remotes = git.remotes_to_follow(&work, "trunk").unwrap();
        assert_eq!(remotes, ["fork", "origin"]);
    }

    #[test]
    fn a_background_fetch_says_whether_anything_changed() {
        let repos = Repos::new();
        let (git, work, seed) = (&repos.git, repos.at("work"), repos.at("seed"));
        let remotes = ["origin".to_owned()];
        let fetch = || git.fetch_in_background(&work, &remotes).unwrap();
        assert!(!fetch().changed);
        commit(git, &seed, "later");
        run(git, &seed, &["push", "-q", "origin", "main"]);
        let fetched = fetch();
        assert!(fetched.changed && fetched.failed.is_empty());
        let subject = ["log", "-1", "--format=%s", "origin/main"];
        assert_eq!(run(git, &work, &subject), "later");
        assert!(!fetch().changed);
        // What the user's own `git merge FETCH_HEAD` takes is not touched.
        assert!(!git.common_dir(&work).unwrap().join("FETCH_HEAD").exists());
    }

    #[test]
    fn a_remote_that_fails_does_not_keep_the_next_from_being_fetched() {
        let repos = Repos::new();
        let (git, work, seed) = (&repos.git, repos.at("work"), repos.at("seed"));
        run(git, &work, &["remote", "set-url", "fork", "../gone.git"]);
        commit(git, &seed, "later");
        run(git, &seed, &["push", "-q", "origin", "main"]);
        let remotes = ["fork".to_owned(), "origin".to_owned()];
        let fetched = git.fetch_in_background(&work, &remotes).unwrap();
        assert!(fetched.changed);
        let failed: Vec<&str> = fetched.failed.iter().map(|(name, _)| &**name).collect();
        assert_eq!(failed, ["fork"]);
    }

    /// A server on this machine that wants a password: the user's askpass
    /// program is not started, their credential helper is told to stay
    /// quiet, and the fetch fails at once.
    #[test]
    fn a_background_fetch_asks_for_no_password() {
        let repos = Repos::new();
        let (git, work) = (&repos.git, repos.at("work"));
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 4096]);
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\n\
                      Content-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        let askpass = repos.at("askpass.sh");
        let (asked, helped) = (repos.at("asked"), repos.at("helped"));
        let unix = |path: &Path| path.to_str().unwrap().replace('\\', "/");
        let script = format!("#!/bin/sh\ntouch '{}'\necho secret\n", unix(&asked));
        fs::write(&askpass, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&askpass, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let helper = format!(
            "!f() {{ echo \"$GCM_INTERACTIVE\" > '{}'; }}; f",
            unix(&helped)
        );
        for (key, value) in [
            (
                "remote.origin.url",
                &*format!("http://127.0.0.1:{port}/x.git"),
            ),
            ("http.proxy", ""),
            ("core.askPass", &unix(&askpass)),
            // Only ours, not this machine's.
            ("credential.helper", ""),
        ] {
            run(git, &work, &["config", key, value]);
        }
        run(
            git,
            &work,
            &["config", "--add", "credential.helper", &helper],
        );
        let remotes = ["origin".to_owned()];
        let fetched = git.fetch_in_background(&work, &remotes).unwrap();
        let [(_, err)] = &fetched.failed[..] else {
            panic!("it needs a password: {fetched:?}");
        };
        assert!(err.to_string().contains("could not read"), "{err}");
        assert_eq!(fs::read_to_string(&helped).unwrap().trim(), "never");
        assert!(!asked.exists(), "the askpass program was started");
    }

    /// The user's own ssh runs, with the option that makes it fail rather
    /// than ask.
    #[test]
    fn a_background_fetch_over_ssh_uses_the_users_ssh_and_never_asks() {
        assert_eq!(never_asking("ssh -i k"), "ssh -i k -o BatchMode=yes");
        let plink = r"'C:\PuTTY\TortoisePlink.exe'";
        assert_eq!(never_asking(plink), format!("{plink} -batch"));

        let repos = Repos::new();
        let (git, work) = (&repos.git, repos.at("work"));
        let said = repos.at("said");
        let to = said.to_str().unwrap().replace('\\', "/");
        let ssh = format!("f() {{ echo \"$@\" >> '{to}'; exit 1; }}; f");
        for (key, value) in [
            ("remote.origin.url", "ssh://example.invalid/x.git"),
            ("core.sshCommand", &*ssh),
            ("ssh.variant", "ssh"),
        ] {
            run(git, &work, &["config", key, value]);
        }
        let remotes = ["origin".to_owned()];
        let fetched = git.fetch_in_background(&work, &remotes).unwrap();
        assert_eq!(fetched.failed.len(), 1);
        let said = fs::read_to_string(said).unwrap();
        assert!(said.contains("BatchMode=yes") && said.contains("example.invalid"));
    }
}
