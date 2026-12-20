//! What the git button does on GitHub (ADR 0019), each one `gh pr`
//! command on the user's own login: opening a branch's pull request
//! ([`create`]), bringing its branch up to date with the base on GitHub
//! ([`update_branch`]) and merging it ([`merge`]).
//!
//! Every command names the repository (`-R owner/name`) and the pull
//! request by number, so `gh` never guesses either from the folder it
//! runs in, and passes every flag a prompt would otherwise ask for, so it
//! never waits for input (`GH_PROMPT_DISABLED` is set too).

use crate::remote::Repo;
use crate::run::{Gh, RunError};

/// What a pull request is opened with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPullRequest {
    /// The branch it is for, as named on GitHub; it must be pushed.
    pub head: String,
    /// The branch it would merge into; the repository's default branch
    /// on GitHub when `None`.
    pub base: Option<String>,
    pub title: String,
    /// Markdown; may be empty.
    pub body: String,
    pub draft: bool,
}

/// A pull request that was opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub number: u64,
    pub url: String,
}

/// How GitHub brings a branch up to date with its base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Update {
    Rebase,
    Merge,
}

/// How GitHub merges a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Merge {
    Squash,
    MergeCommit,
    Rebase,
}

/// Why a `gh pr` command did not do what it was asked, worded for people.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PrError {
    /// No `gh` to run.
    #[error(
        "GitHub's CLI, gh, was not found: install it from https://cli.github.com, then run gh auth login"
    )]
    NotInstalled,
    /// `gh` has no account for github.com, or its token stopped working.
    #[error("gh is not signed in to GitHub: run gh auth login in a terminal")]
    SignedOut,
    /// GitHub will not merge it yet (a required review or check, a
    /// conflict), in its own words.
    #[error("GitHub will not merge it yet: {0}")]
    Blocked(String),
    #[error("{0}")]
    Run(RunError),
    /// `gh` ran and refused, in its own words.
    #[error("{0}")]
    Failed(String),
}

impl From<RunError> for PrError {
    fn from(err: RunError) -> Self {
        match err {
            RunError::NotFound(_) => Self::NotInstalled,
            other => Self::Run(other),
        }
    }
}

/// Open `pull` in `repo`: `gh pr create`, which prints the new pull
/// request's URL.
pub async fn create(gh: &dyn Gh, repo: &Repo, pull: &NewPullRequest) -> Result<Opened, PrError> {
    let mut args = pr_args("create", repo);
    args.extend(["--head".to_owned(), pull.head.clone()]);
    if let Some(base) = &pull.base {
        args.extend(["--base".to_owned(), base.clone()]);
    }
    args.extend([
        "--title".to_owned(),
        pull.title.clone(),
        "--body".to_owned(),
        pull.body.clone(),
    ]);
    if pull.draft {
        args.push("--draft".to_owned());
    }
    let stdout = ran(gh, args).await?;
    let url = stdout
        .lines()
        .map(str::trim)
        .rfind(|line| line.starts_with("https://"))
        .ok_or_else(|| {
            PrError::Failed(format!(
                "gh opened no pull request it could name: {}",
                stdout.trim()
            ))
        })?;
    let number = number_in(url)
        .ok_or_else(|| PrError::Failed(format!("gh named a pull request with no number: {url}")))?;
    Ok(Opened {
        number,
        url: url.to_owned(),
    })
}

/// Have GitHub bring pull request `number`'s branch up to date with its
/// base, by `update`: `gh pr update-branch`. GitHub rewrites the branch
/// itself; nothing is pushed from here.
pub async fn update_branch(
    gh: &dyn Gh,
    repo: &Repo,
    number: u64,
    update: Update,
) -> Result<(), PrError> {
    let mut args = pr_args("update-branch", repo);
    args.push(number.to_string());
    if update == Update::Rebase {
        args.push("--rebase".to_owned());
    }
    ran(gh, args).await.map(drop)
}

/// Merge pull request `number` by `method`: `gh pr merge`. Its branch is
/// left where it is (a thread's worktree may have it checked out).
pub async fn merge(gh: &dyn Gh, repo: &Repo, number: u64, method: Merge) -> Result<(), PrError> {
    let mut args = pr_args("merge", repo);
    args.push(number.to_string());
    args.push(
        match method {
            Merge::Squash => "--squash",
            Merge::MergeCommit => "--merge",
            Merge::Rebase => "--rebase",
        }
        .to_owned(),
    );
    ran(gh, args).await.map_err(|err| match err {
        PrError::Failed(said) if said.contains("not mergeable") => PrError::Blocked(why_not(&said)),
        other => other,
    })?;
    Ok(())
}

fn pr_args(command: &str, repo: &Repo) -> Vec<String> {
    vec![
        "pr".to_owned(),
        command.to_owned(),
        "-R".to_owned(),
        repo.to_string(),
    ]
}

/// Run `gh` with `args` and return its stdout, or why it failed.
async fn ran(gh: &dyn Gh, args: Vec<String>) -> Result<String, PrError> {
    let ran = gh.run(args).await?;
    if ran.success {
        return Ok(ran.stdout);
    }
    let said = [ran.stderr.trim(), ran.stdout.trim()]
        .into_iter()
        .find(|said| !said.is_empty())
        .unwrap_or("gh failed and said nothing");
    if said.contains("gh auth login") {
        return Err(PrError::SignedOut);
    }
    Err(PrError::Failed(said.to_owned()))
}

/// The number at the end of a pull request's URL
/// (`https://github.com/o/n/pull/131`).
fn number_in(url: &str) -> Option<u64> {
    let (rest, number) = url.trim_end_matches('/').rsplit_once('/')?;
    rest.ends_with("/pull").then_some(())?;
    number.parse().ok()
}

/// What `gh pr merge` said stands in the way, without its advice to pass
/// `--auto` or `--admin` (the button offers neither) or its leading mark.
fn why_not(said: &str) -> String {
    said.lines()
        .map(|line| {
            let line = line.trim();
            ["X ", "! "]
                .iter()
                .find_map(|mark| line.strip_prefix(mark))
                .unwrap_or(line)
        })
        .filter(|line| !line.is_empty() && !line.starts_with("To "))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeGh;

    fn new_pull(draft: bool) -> NewPullRequest {
        NewPullRequest {
            head: "eng-412".into(),
            base: Some("main".into()),
            title: "Rate-limit exports".into(),
            body: String::new(),
            draft,
        }
    }

    #[tokio::test]
    async fn a_pull_request_is_opened_merged_and_updated_by_number_in_its_repository() {
        let gh = FakeGh::signed_in("octocat");
        gh.set_next_number(131);
        let repo = Repo::new("octo", "app");
        let opened = create(&gh, &repo, &new_pull(true)).await.unwrap();
        assert_eq!(
            opened,
            Opened {
                number: 131,
                url: "https://github.com/octo/app/pull/131".into()
            }
        );
        assert_eq!(
            gh.pr_commands()[0],
            [
                "create",
                "-R",
                "octo/app",
                "--head",
                "eng-412",
                "--base",
                "main",
                "--title",
                "Rate-limit exports",
                "--body",
                "",
                "--draft"
            ]
        );
        assert!(matches!(
            create(&gh, &repo, &new_pull(false)).await,
            Err(PrError::Failed(said)) if said.contains("already exists")
        ));
        update_branch(&gh, &repo, 131, Update::Rebase)
            .await
            .unwrap();
        update_branch(&gh, &repo, 131, Update::Merge).await.unwrap();
        merge(&gh, &repo, 131, Merge::Squash).await.unwrap();
        let commands = gh.pr_commands();
        assert_eq!(
            commands[2],
            ["update-branch", "-R", "octo/app", "131", "--rebase"]
        );
        assert_eq!(commands[3], ["update-branch", "-R", "octo/app", "131"]);
        assert_eq!(commands[4], ["merge", "-R", "octo/app", "131", "--squash"]);
        assert_eq!(
            gh.pull_request("octo", "app", "eng-412").unwrap().state,
            crate::PrState::Merged
        );
    }

    #[tokio::test]
    async fn no_gh_a_signed_out_one_and_a_blocked_merge_say_what_to_do() {
        let repo = Repo::new("octo", "app");
        assert_eq!(
            create(&FakeGh::not_installed(), &repo, &new_pull(false)).await,
            Err(PrError::NotInstalled)
        );
        assert_eq!(
            create(&FakeGh::signed_out(), &repo, &new_pull(false)).await,
            Err(PrError::SignedOut)
        );
        let gh = FakeGh::signed_in("octocat");
        gh.block_merges(Some(
            "X Pull request octo/app#1 is not mergeable: the base branch policy prohibits the merge.\n\
             To have the pull request merged after all the requirements have been met, add the `--auto` flag.",
        ));
        let blocked = merge(&gh, &repo, 1, Merge::MergeCommit).await.unwrap_err();
        assert_eq!(
            blocked.to_string(),
            "GitHub will not merge it yet: Pull request octo/app#1 is not mergeable: the base branch policy prohibits the merge."
        );
    }

    #[test]
    fn the_number_comes_from_the_url() {
        assert_eq!(number_in("https://github.com/octo/app/pull/131"), Some(131));
        assert_eq!(number_in("https://github.com/octo/app/pull/7/"), Some(7));
        assert_eq!(number_in("https://github.com/octo/app/issues/7"), None);
        assert_eq!(number_in("https://github.com/octo/app"), None);
    }

    /// What gh 2.106.0 prints when branch protection blocks a merge.
    #[test]
    fn a_blocked_merge_keeps_githubs_reason_and_drops_flags_the_button_lacks() {
        let said = "X Pull request octo/app#131 is not mergeable: the base branch policy prohibits the merge.\n\
            To have the pull request merged after all the requirements have been met, add the `--auto` flag.\n\
            To use administrator privileges to immediately merge the pull request, add the `--admin` flag.\n";
        assert_eq!(
            why_not(said),
            "Pull request octo/app#131 is not mergeable: the base branch policy prohibits the merge."
        );
    }
}
