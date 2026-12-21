//! What the Pull requests panel does to a pull request (ADR 0022), each
//! through the user's own `gh pr`: comment on it, close it, merge it, and
//! have GitHub merge it once it can.
//!
//! A merge names the commit the user saw (`--match-head-commit`), so
//! GitHub refuses it when something was pushed since. A comment goes in on
//! standard input: it may be longer than a Windows command line, and may
//! start with a dash.

use crate::remote::Repo;
use crate::run::{Gh, Ran, RunError};

/// How a pull request's commits reach its base branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    fn flag(self) -> &'static str {
        match self {
            Self::Merge => "--merge",
            Self::Squash => "--squash",
            Self::Rebase => "--rebase",
        }
    }
}

/// What to do to a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullAction {
    /// Comment `body` (GitHub's Markdown) on its conversation.
    Comment { body: String },
    /// Close it without merging, then comment `body` unless it is blank.
    /// In that order, so trying again after a refusal never comments
    /// twice.
    Close { body: String },
    /// Merge it now, if `head_oid` is still its newest commit.
    Merge {
        method: MergeMethod,
        head_oid: String,
    },
    /// Have GitHub merge it once its requirements are met (auto-merge).
    MergeWhenReady {
        method: MergeMethod,
        head_oid: String,
    },
    /// Do not have GitHub merge it by itself after all.
    CancelMergeWhenReady,
}

/// Do `action` to pull request `number` of `repo`; why not, in `gh`'s
/// words, if GitHub refused or could not be asked.
pub async fn act_on_pull_request(
    gh: &dyn Gh,
    repo: &Repo,
    number: u64,
    action: PullAction,
) -> Result<(), String> {
    let run = |command: &'static str, flags: Vec<String>, input: String| {
        let mut args = vec![
            "pr".to_owned(),
            command.to_owned(),
            number.to_string(),
            "--repo".to_owned(),
            format!("{}/{}", repo.owner, repo.name),
        ];
        args.extend(flags);
        gh.run_with_input(args, input)
    };
    let comment = |body: String| run("comment", vec!["--body-file".into(), "-".into()], body);
    let merge = |method: MergeMethod, head_oid: String, auto: bool| {
        let mut flags = vec![
            method.flag().to_owned(),
            "--match-head-commit".to_owned(),
            head_oid,
        ];
        if auto {
            flags.push("--auto".to_owned());
        }
        run("merge", flags, String::new())
    };
    match action {
        PullAction::Comment { body } => said(comment(body).await),
        PullAction::Close { body } => {
            said(run("close", Vec::new(), String::new()).await)?;
            if body.trim().is_empty() {
                return Ok(());
            }
            said(comment(body).await)
                .map_err(|reason| format!("It is closed, but without the comment: {reason}"))
        }
        PullAction::Merge { method, head_oid } => said(merge(method, head_oid, false).await),
        PullAction::MergeWhenReady { method, head_oid } => {
            said(merge(method, head_oid, true).await)
        }
        PullAction::CancelMergeWhenReady => {
            said(run("merge", vec!["--disable-auto".into()], String::new()).await)
        }
    }
}

/// Why `gh` failed, if it did.
fn said(ran: Result<Ran, RunError>) -> Result<(), String> {
    let ran = ran.map_err(|err| match err {
        // It was killed, perhaps after GitHub had done it.
        RunError::TimedOut(_) => {
            format!("{err}. It may have gone through: look before trying again.")
        }
        err => err.to_string(),
    })?;
    if ran.success {
        return Ok(());
    }
    let why = [ran.stderr.trim(), ran.stdout.trim()]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or("gh failed and did not say why");
    Err(why.to_owned())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use oneiric_process::ResolveError;

    use super::*;
    use crate::run::Running;

    /// A `gh` that keeps what it is asked and fails with `failing`, if
    /// set.
    #[derive(Default)]
    struct Recorder {
        calls: Mutex<Vec<(String, String)>>,
        failing: Option<&'static str>,
    }

    impl Recorder {
        fn calls(&self) -> Vec<(String, String)> {
            self.calls.lock().unwrap().clone()
        }

        async fn did(&self, action: PullAction) -> Result<(), String> {
            act_on_pull_request(self, &Repo::new("octo", "app"), 31, action).await
        }
    }

    impl Gh for Recorder {
        fn locate(&self) -> Result<PathBuf, ResolveError> {
            Ok("gh".into())
        }

        fn run_with_input(&self, args: Vec<String>, input: String) -> Running {
            self.calls.lock().unwrap().push((args.join(" "), input));
            let ran = Ran {
                stdout: String::new(),
                stderr: self.failing.unwrap_or_default().to_owned(),
                success: self.failing.is_none(),
            };
            Box::pin(async move { Ok(ran) })
        }
    }

    #[tokio::test]
    async fn a_comment_goes_in_on_standard_input() {
        let gh = Recorder::default();
        let body = "--looks good\n\nMerge it.";
        gh.did(PullAction::Comment { body: body.into() })
            .await
            .unwrap();
        assert_eq!(
            gh.calls(),
            [(
                "pr comment 31 --repo octo/app --body-file -".into(),
                body.into()
            )]
        );
    }

    #[tokio::test]
    async fn a_merge_names_its_method_and_the_commit_seen() {
        let gh = Recorder::default();
        let (method, head_oid) = (MergeMethod::Squash, "abc123".to_owned());
        gh.did(PullAction::Merge {
            method,
            head_oid: head_oid.clone(),
        })
        .await
        .unwrap();
        gh.did(PullAction::MergeWhenReady { method, head_oid })
            .await
            .unwrap();
        gh.did(PullAction::CancelMergeWhenReady).await.unwrap();
        let calls: Vec<String> = gh.calls().into_iter().map(|(args, _)| args).collect();
        assert_eq!(
            calls,
            [
                "pr merge 31 --repo octo/app --squash --match-head-commit abc123",
                "pr merge 31 --repo octo/app --squash --match-head-commit abc123 --auto",
                "pr merge 31 --repo octo/app --disable-auto",
            ]
        );
    }

    #[tokio::test]
    async fn closing_comes_first_and_comments_only_with_something_to_say() {
        let gh = Recorder::default();
        gh.did(PullAction::Close { body: " ".into() })
            .await
            .unwrap();
        assert_eq!(gh.calls().len(), 1);
        gh.did(PullAction::Close {
            body: "Replaced by #32.".into(),
        })
        .await
        .unwrap();
        let commands: Vec<String> = gh
            .calls()
            .into_iter()
            .filter_map(|(args, _)| args.split(' ').nth(1).map(str::to_owned))
            .collect();
        assert_eq!(commands, ["close", "close", "comment"]);
    }

    /// One GitHub would not close gets no comment either.
    #[tokio::test]
    async fn a_refusal_comes_back_in_ghs_words() {
        let said = "GraphQL: Head branch was modified (mergePullRequest)";
        let gh = Recorder {
            failing: Some(said),
            ..Recorder::default()
        };
        assert_eq!(
            gh.did(PullAction::Close { body: "x".into() }).await,
            Err(said.into())
        );
        assert_eq!(gh.calls().len(), 1);
    }
}
