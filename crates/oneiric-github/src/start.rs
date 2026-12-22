//! What a thread can start from on GitHub (ADR 0022): a repository's open
//! issues and pull requests, searched as the user types and capped, and
//! one issue's text to put in a thread's first message.
//!
//! Each is one `gh issue` or `gh pr` call with the repository named
//! (`--repo owner/name`), so it never depends on the folder `gh` runs in.
//! A search costs a point of the user's shared GraphQL budget, so the
//! client asks once typing pauses, not on every key.

use serde::Deserialize;

use crate::pulls::QueryError;
use crate::remote::Repo;
use crate::run::{Gh, Ran};

/// An open issue a thread can start from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub url: String,
}

/// An issue's text, for a thread's first message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueText {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// Its description, as written (Markdown); empty if it has none.
    pub body: String,
}

/// An open pull request a thread can start from: its head branch is
/// checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPull {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// Its head branch's name.
    pub branch: String,
    /// Its head branch is in a fork, not in the repository itself.
    pub from_fork: bool,
}

/// `repo`'s open issues that match `query` (GitHub's search, as its
/// issue list's search box takes it; empty: every open one), newest
/// first, at most `limit`.
pub async fn open_issues(
    gh: &dyn Gh,
    repo: &Repo,
    query: &str,
    limit: usize,
) -> Result<Vec<Issue>, QueryError> {
    #[derive(Deserialize)]
    struct Found {
        number: u64,
        title: String,
        url: String,
    }
    let ran = gh
        .run(list_args("issue", repo, query, limit, "number,title,url"))
        .await?;
    let found: Vec<Found> = read(&ran)?;
    Ok(found
        .into_iter()
        .map(|found| Issue {
            number: found.number,
            title: found.title,
            url: found.url,
        })
        .collect())
}

/// `repo`'s open pull requests that match `query`, as [`open_issues`].
pub async fn open_pulls(
    gh: &dyn Gh,
    repo: &Repo,
    query: &str,
    limit: usize,
) -> Result<Vec<OpenPull>, QueryError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Found {
        number: u64,
        title: String,
        url: String,
        head_ref_name: String,
        #[serde(default)]
        is_cross_repository: bool,
    }
    let fields = "number,title,url,headRefName,isCrossRepository";
    let ran = gh.run(list_args("pr", repo, query, limit, fields)).await?;
    let found: Vec<Found> = read(&ran)?;
    Ok(found
        .into_iter()
        .map(|found| OpenPull {
            number: found.number,
            title: found.title,
            url: found.url,
            branch: found.head_ref_name,
            from_fork: found.is_cross_repository,
        })
        .collect())
}

/// Issue `number` of `repo`, with its description.
pub async fn issue(gh: &dyn Gh, repo: &Repo, number: u64) -> Result<IssueText, QueryError> {
    #[derive(Deserialize)]
    struct Found {
        number: u64,
        title: String,
        url: String,
        #[serde(default)]
        body: String,
    }
    let args = vec![
        "issue".to_owned(),
        "view".to_owned(),
        number.to_string(),
        "--repo".to_owned(),
        repo.to_string(),
        "--json".to_owned(),
        "number,title,url,body".to_owned(),
    ];
    let ran = gh.run(args).await?;
    let found: Found = read(&ran)?;
    Ok(IssueText {
        number: found.number,
        title: found.title,
        url: found.url,
        body: found.body,
    })
}

/// A pull request's text, for an agent to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullText {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// Its description, as written (Markdown); empty if it has none.
    pub body: String,
    /// Its head branch's name, and the branch it is to be merged into.
    pub branch: String,
    pub base: String,
}

/// Pull request `number` of `repo`, open or not, with its description.
pub async fn pull(gh: &dyn Gh, repo: &Repo, number: u64) -> Result<PullText, QueryError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Found {
        number: u64,
        title: String,
        url: String,
        #[serde(default)]
        body: String,
        head_ref_name: String,
        base_ref_name: String,
    }
    let args = vec![
        "pr".to_owned(),
        "view".to_owned(),
        number.to_string(),
        "--repo".to_owned(),
        repo.to_string(),
        "--json".to_owned(),
        "number,title,url,body,headRefName,baseRefName".to_owned(),
    ];
    let ran = gh.run(args).await?;
    let found: Found = read(&ran)?;
    Ok(PullText {
        number: found.number,
        title: found.title,
        url: found.url,
        body: found.body,
        branch: found.head_ref_name,
        base: found.base_ref_name,
    })
}

/// `gh <kind> list` for `repo`'s open ones matching `query`, as `fields`.
fn list_args(kind: &str, repo: &Repo, query: &str, limit: usize, fields: &str) -> Vec<String> {
    let mut args = vec![
        kind.to_owned(),
        "list".to_owned(),
        "--repo".to_owned(),
        repo.to_string(),
        "--state".to_owned(),
        "open".to_owned(),
        "--limit".to_owned(),
        limit.max(1).to_string(),
        "--json".to_owned(),
        fields.to_owned(),
    ];
    let query = query.trim();
    if !query.is_empty() {
        // One argument: gh hands it to GitHub's search as it is.
        args.extend(["--search".to_owned(), query.to_owned()]);
    }
    args
}

/// What `gh` answered, read as JSON; its own words if it failed.
fn read<T: for<'de> Deserialize<'de>>(ran: &Ran) -> Result<T, QueryError> {
    if !ran.success {
        let said = ran.stderr.trim();
        return Err(QueryError::Failed(if said.is_empty() {
            "gh failed and said nothing".to_owned()
        } else {
            said.to_owned()
        }));
    }
    serde_json::from_str(ran.stdout.trim())
        .map_err(|err| QueryError::Failed(format!("gh's answer could not be read: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_is_one_argument_and_an_empty_one_is_left_out() {
        let repo = Repo::new("acme", "web");
        assert_eq!(
            list_args("issue", &repo, "  csv emoji ", 20, "number"),
            [
                "issue",
                "list",
                "--repo",
                "acme/web",
                "--state",
                "open",
                "--limit",
                "20",
                "--json",
                "number",
                "--search",
                "csv emoji"
            ]
        );
        assert!(!list_args("pr", &repo, " ", 20, "number").contains(&"--search".to_owned()));
    }

    #[test]
    fn a_failure_is_ghs_own_words() {
        let ran = Ran {
            stdout: String::new(),
            stderr: "GraphQL: Could not resolve to a Repository\n".into(),
            success: false,
        };
        assert_eq!(
            read::<Vec<u64>>(&ran),
            Err(QueryError::Failed(
                "GraphQL: Could not resolve to a Repository".into()
            ))
        );
    }
}
