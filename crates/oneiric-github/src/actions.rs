//! What the Pull requests panel does to a pull request (ADR 0023), each
//! through the user's own `gh`: comment on it, close it, merge it, and
//! have GitHub merge it once it can (`gh pr`); edit it, and review it: its
//! line comments, replies, a review being written and submitted (GraphQL
//! mutations, which `gh pr` has no commands for).
//!
//! A merge names the commit the user saw (`--match-head-commit`), so
//! GitHub refuses it when something was pushed since. A comment goes in on
//! standard input: it may be longer than a Windows command line, and may
//! start with a dash.

use serde::Deserialize;
use serde_json::json;

use crate::details::{self, DetailField};
use crate::remote::Repo;
use crate::run::{Gh, Ran, RunError};
use crate::thread_pulls::{GraphqlError, first_error};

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
    Comment {
        body: String,
    },
    /// Close it without merging, then comment `body` unless it is blank.
    /// In that order, so trying again after a refusal never comments
    /// twice.
    Close {
        body: String,
    },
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
    /// Make `body` its description, if that is still `was`: an agent may
    /// have rewritten it meanwhile.
    Describe {
        body: String,
        was: String,
    },
    /// Add `add` to a detail and take `remove` out, each an option's id
    /// ([`crate::pull_request_options`]).
    SetDetails {
        field: DetailField,
        add: Vec<String>,
        remove: Vec<String>,
    },
    /// Answer review thread `thread`.
    Reply {
        thread: String,
        body: String,
    },
    /// Resolve review thread `thread`, or open it again.
    Resolve {
        thread: String,
        resolved: bool,
    },
    /// Comment on lines of its diff as of `head_oid`: at once, or, with
    /// `in_review`, as part of the user's review, started if there is none.
    CommentOnLines {
        lines: LineRange,
        body: String,
        head_oid: String,
        in_review: bool,
    },
    /// Start a review with nothing in it yet.
    StartReview {
        head_oid: String,
    },
    /// Submit the user's review, or one that only says this.
    SubmitReview {
        event: ReviewEvent,
        body: String,
        head_oid: String,
    },
    /// Throw the user's unsubmitted review away, its comments too.
    DiscardReview,
    /// Change a comment of the user's.
    EditReviewComment {
        comment: String,
        body: String,
    },
    DeleteReviewComment {
        comment: String,
    },
    /// Mark a file as viewed, or not.
    MarkViewed {
        path: String,
        viewed: bool,
    },
}

/// Lines of a pull request's diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineRange {
    pub path: String,
    /// The last line.
    pub end: LineSpot,
    /// The first, when there are several.
    pub start: Option<LineSpot>,
}

/// A line by its number on one side of the diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineSpot {
    pub side: DiffSide,
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiffSide {
    /// Before the change: a deleted line.
    Old,
    /// After it.
    New,
}

impl DiffSide {
    pub(crate) fn named(name: &str) -> Self {
        if name == "LEFT" { Self::Old } else { Self::New }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Old => "LEFT",
            Self::New => "RIGHT",
        }
    }
}

/// What a review says of the pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewEvent {
    Approve,
    RequestChanges,
    Comment,
}

impl ReviewEvent {
    fn name(self) -> &'static str {
        match self {
            Self::Approve => "APPROVE",
            Self::RequestChanges => "REQUEST_CHANGES",
            Self::Comment => "COMMENT",
        }
    }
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
        PullAction::Describe { body, was } => {
            let now = target(gh, repo, number).await?;
            if plain(&now.body) != plain(&was) {
                return Err(
                    "The description changed on GitHub since it was opened here. Copy your text, \
                     cancel, and edit it again."
                        .to_owned(),
                );
            }
            details::update(gh, json!({ "pullRequestId": now.id, "body": body })).await
        }
        PullAction::SetDetails { field, add, remove } => {
            details::set_details(gh, repo, number, field, &add, &remove).await
        }
        PullAction::Reply { thread, body } => {
            graphql(
                gh,
                "mutation($input: AddPullRequestReviewThreadReplyInput!) { addPullRequestReviewThreadReply(input: $input) { clientMutationId } }",
                json!({ "input": { "pullRequestReviewThreadId": thread, "body": body } }),
            )
            .await
        }
        PullAction::Resolve {
            thread,
            resolved: true,
        } => {
            graphql(
                gh,
                "mutation($input: ResolveReviewThreadInput!) { resolveReviewThread(input: $input) { clientMutationId } }",
                json!({ "input": { "threadId": thread } }),
            )
            .await
        }
        PullAction::Resolve {
            thread,
            resolved: false,
        } => {
            graphql(
                gh,
                "mutation($input: UnresolveReviewThreadInput!) { unresolveReviewThread(input: $input) { clientMutationId } }",
                json!({ "input": { "threadId": thread } }),
            )
            .await
        }
        PullAction::CommentOnLines {
            lines,
            body,
            head_oid,
            in_review,
        } => {
            let now = target(gh, repo, number).await?;
            let mut thread = json!({
                "path": lines.path, "body": body,
                "line": lines.end.line, "side": lines.end.side.name(),
            });
            if let Some(start) = lines.start {
                thread["startLine"] = start.line.into();
                thread["startSide"] = start.side.name().into();
            }
            match (now.review(), in_review) {
                (Some(review), true) => {
                    thread["pullRequestReviewId"] = review.into();
                    graphql(
                        gh,
                        "mutation($input: AddPullRequestReviewThreadInput!) { addPullRequestReviewThread(input: $input) { clientMutationId } }",
                        json!({ "input": thread }),
                    )
                    .await
                }
                // GitHub keeps one review at a time.
                (Some(_), false) => {
                    Err("You have a review started: add this to it, or submit it first.".to_owned())
                }
                (None, in_review) => {
                    let mut review = json!({
                        "pullRequestId": now.id, "commitOID": head_oid, "threads": [thread],
                    });
                    if !in_review {
                        review["event"] = ReviewEvent::Comment.name().into();
                    }
                    add_review(gh, review).await
                }
            }
        }
        PullAction::StartReview { head_oid } => {
            let now = target(gh, repo, number).await?;
            if now.review().is_some() {
                return Ok(());
            }
            add_review(gh, json!({ "pullRequestId": now.id, "commitOID": head_oid })).await
        }
        PullAction::SubmitReview {
            event,
            body,
            head_oid,
        } => {
            let now = target(gh, repo, number).await?;
            let Some(review) = now.review() else {
                return add_review(
                    gh,
                    json!({
                        "pullRequestId": now.id, "commitOID": head_oid,
                        "event": event.name(), "body": body,
                    }),
                )
                .await;
            };
            graphql(
                gh,
                "mutation($input: SubmitPullRequestReviewInput!) { submitPullRequestReview(input: $input) { clientMutationId } }",
                json!({ "input": {
                    "pullRequestReviewId": review, "event": event.name(), "body": body,
                } }),
            )
            .await
        }
        PullAction::DiscardReview => {
            let now = target(gh, repo, number).await?;
            let Some(review) = now.review() else {
                return Ok(());
            };
            graphql(
                gh,
                "mutation($input: DeletePullRequestReviewInput!) { deletePullRequestReview(input: $input) { clientMutationId } }",
                json!({ "input": { "pullRequestReviewId": review } }),
            )
            .await
        }
        PullAction::EditReviewComment { comment, body } => {
            graphql(
                gh,
                "mutation($input: UpdatePullRequestReviewCommentInput!) { updatePullRequestReviewComment(input: $input) { clientMutationId } }",
                json!({ "input": { "pullRequestReviewCommentId": comment, "body": body } }),
            )
            .await
        }
        PullAction::DeleteReviewComment { comment } => {
            graphql(
                gh,
                "mutation($input: DeletePullRequestReviewCommentInput!) { deletePullRequestReviewComment(input: $input) { clientMutationId } }",
                json!({ "input": { "id": comment } }),
            )
            .await
        }
        PullAction::MarkViewed { path, viewed } => {
            let now = target(gh, repo, number).await?;
            let input = json!({ "input": { "pullRequestId": now.id, "path": path } });
            graphql(
                gh,
                if viewed {
                    "mutation($input: MarkFileAsViewedInput!) { markFileAsViewed(input: $input) { clientMutationId } }"
                } else {
                    "mutation($input: UnmarkFileAsViewedInput!) { unmarkFileAsViewed(input: $input) { clientMutationId } }"
                },
                input,
            )
            .await
        }
    }
}

async fn add_review(gh: &dyn Gh, input: serde_json::Value) -> Result<(), String> {
    graphql(
        gh,
        "mutation($input: AddPullRequestReviewInput!) { addPullRequestReview(input: $input) { clientMutationId } }",
        json!({ "input": input }),
    )
    .await
}

/// Run a mutation, its variables in JSON on standard input: text of any
/// length, and never part of the query.
pub(crate) async fn graphql(
    gh: &dyn Gh,
    query: &str,
    variables: serde_json::Value,
) -> Result<(), String> {
    let args = ["api", "graphql", "--input", "-"].map(str::to_owned);
    let input = json!({ "query": query, "variables": variables });
    said(gh.run_with_input(args.into(), input.to_string()).await)
}

/// Delete what is at `path` of the REST API, `body` saying which of it.
pub(crate) async fn delete(
    gh: &dyn Gh,
    path: String,
    body: serde_json::Value,
) -> Result<(), String> {
    let args = ["api", "--method", "DELETE", &path, "--input", "-"].map(str::to_owned);
    said(gh.run_with_input(args.into(), body.to_string()).await)
}

/// Text as GitHub's page would show it: its line ends and last blank lines
/// may change on the way.
fn plain(text: &str) -> String {
    text.replace("\r\n", "\n").trim_end().to_owned()
}

/// The pull request a mutation is for, as it is now.
#[derive(Deserialize)]
struct Target {
    id: String,
    #[serde(default)]
    body: String,
    pending: Option<Reviews>,
}

#[derive(Deserialize)]
struct Reviews {
    #[serde(default)]
    nodes: Vec<Option<ReviewId>>,
}

#[derive(Deserialize)]
struct ReviewId {
    id: String,
}

impl Target {
    /// The user's review not yet submitted, which only they see.
    fn review(&self) -> Option<&str> {
        let review = self.pending.as_ref()?.nodes.first()?.as_ref()?;
        Some(&review.id)
    }
}

async fn target(gh: &dyn Gh, repo: &Repo, number: u64) -> Result<Target, String> {
    #[derive(Deserialize)]
    struct Answer {
        data: Option<Data>,
        #[serde(default)]
        errors: Vec<GraphqlError>,
    }
    #[derive(Deserialize)]
    struct Data {
        repository: Option<Repository>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Repository {
        pull_request: Option<Target>,
    }
    let args = vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "-f".to_owned(),
        "query=query($o: String!, $n: String!, $target: Int!) { repository(owner: $o, name: $n) { \
         pullRequest(number: $target) { id body \
         pending: reviews(states: PENDING, first: 1) { nodes { id } } } } }"
            .to_owned(),
        "-f".to_owned(),
        format!("o={}", repo.owner),
        "-f".to_owned(),
        format!("n={}", repo.name),
        "-F".to_owned(),
        format!("target={number}"),
    ];
    let ran = gh.run(args).await.map_err(|err| err.to_string())?;
    let answer: Answer = match serde_json::from_str(ran.stdout.trim()) {
        Ok(answer) => answer,
        Err(err) => {
            let said = ran.stderr.trim();
            return Err(if said.is_empty() {
                format!("GitHub's answer could not be read: {err}")
            } else {
                said.to_owned()
            });
        }
    };
    answer
        .data
        .and_then(|data| data.repository)
        .and_then(|repository| repository.pull_request)
        .ok_or_else(|| first_error(answer.errors))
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
pub(crate) mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use oneiric_process::ResolveError;

    use super::*;
    use crate::run::Running;

    /// A `gh` that keeps what it is asked and fails with `failing`, if
    /// set. A query is answered with `answer`; a mutation needs none.
    #[derive(Default)]
    pub(crate) struct Recorder {
        calls: Mutex<Vec<(String, String)>>,
        failing: Option<&'static str>,
        answer: &'static str,
    }

    impl Recorder {
        pub(crate) fn answering(answer: &'static str) -> Self {
            Self {
                answer,
                ..Self::default()
            }
        }

        /// The input of each mutation it ran.
        pub(crate) fn inputs(&self) -> Vec<serde_json::Value> {
            self.mutations()
                .into_iter()
                .map(|(_, input)| input)
                .collect()
        }

        /// Each mutation it ran, by the field it names, and its input.
        fn mutations(&self) -> Vec<(String, serde_json::Value)> {
            self.calls()
                .into_iter()
                .filter(|(args, _)| args == "api graphql --input -")
                .map(|(_, input)| {
                    let sent: serde_json::Value = serde_json::from_str(&input).unwrap();
                    let query = sent["query"].as_str().unwrap();
                    let name = query.split("{ ").nth(1).unwrap().split('(').next().unwrap();
                    (name.to_owned(), sent["variables"]["input"].clone())
                })
                .collect()
        }

        pub(crate) fn calls(&self) -> Vec<(String, String)> {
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
                stdout: self.answer.to_owned(),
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

    const NO_REVIEW: &str = r#"{"data":{"repository":{"pullRequest":{"id":"PR1","body":"Old\r\ntext\n","pending":{"nodes":[]}}}}}"#;
    const REVIEWING: &str = r#"{"data":{"repository":{"pullRequest":{"id":"PR1","body":"","pending":{"nodes":[{"id":"R1"}]}}}}}"#;

    async fn mutations(
        answer: &'static str,
        action: PullAction,
    ) -> Vec<(String, serde_json::Value)> {
        let gh = Recorder::answering(answer);
        gh.did(action).await.unwrap();
        gh.mutations()
    }

    fn on_lines(in_review: bool) -> PullAction {
        PullAction::CommentOnLines {
            lines: LineRange {
                path: "src/a.rs".into(),
                end: LineSpot {
                    side: DiffSide::New,
                    line: 14,
                },
                start: Some(LineSpot {
                    side: DiffSide::Old,
                    line: 12,
                }),
            },
            body: "Why?".into(),
            head_oid: "abc".into(),
            in_review,
        }
    }

    /// A comment made at once is a review of its own; in a review it
    /// starts one, or joins the one started.
    #[tokio::test]
    async fn a_line_comment_goes_out_at_once_or_into_the_review() {
        let thread = json!({
            "path": "src/a.rs", "body": "Why?", "line": 14, "side": "RIGHT",
            "startLine": 12, "startSide": "LEFT",
        });
        let review = |event: Option<&str>| {
            let mut review =
                json!({ "pullRequestId": "PR1", "commitOID": "abc", "threads": [thread] });
            if let Some(event) = event {
                review["event"] = event.into();
            }
            [("addPullRequestReview".to_owned(), review)]
        };
        assert_eq!(
            mutations(NO_REVIEW, on_lines(false)).await,
            review(Some("COMMENT"))
        );
        assert_eq!(mutations(NO_REVIEW, on_lines(true)).await, review(None));
        let mut joined = thread.clone();
        joined["pullRequestReviewId"] = "R1".into();
        assert_eq!(
            mutations(REVIEWING, on_lines(true)).await,
            [("addPullRequestReviewThread".to_owned(), joined)]
        );
        let gh = Recorder::answering(REVIEWING);
        assert!(gh.did(on_lines(false)).await.is_err());
        assert!(gh.mutations().is_empty());
    }

    #[tokio::test]
    async fn a_review_is_submitted_if_started_and_made_whole_if_not() {
        let submit = || PullAction::SubmitReview {
            event: ReviewEvent::Approve,
            body: "Good".into(),
            head_oid: "abc".into(),
        };
        assert_eq!(
            mutations(REVIEWING, submit()).await,
            [(
                "submitPullRequestReview".to_owned(),
                json!({ "pullRequestReviewId": "R1", "event": "APPROVE", "body": "Good" })
            )]
        );
        assert_eq!(
            mutations(NO_REVIEW, submit()).await[0].1,
            json!({ "pullRequestId": "PR1", "commitOID": "abc", "event": "APPROVE", "body": "Good" })
        );
        let start = || PullAction::StartReview {
            head_oid: "abc".into(),
        };
        assert_eq!(
            mutations(NO_REVIEW, start()).await[0].0,
            "addPullRequestReview"
        );
        assert!(mutations(REVIEWING, start()).await.is_empty());
        assert_eq!(
            mutations(REVIEWING, PullAction::DiscardReview).await[0].0,
            "deletePullRequestReview"
        );
        assert!(
            mutations(NO_REVIEW, PullAction::DiscardReview)
                .await
                .is_empty()
        );
    }

    /// Only what the user saw is replaced; how lines end does not count.
    #[tokio::test]
    async fn a_description_changed_meanwhile_is_not_overwritten() {
        let describe = |was: &str| PullAction::Describe {
            body: "New".into(),
            was: was.into(),
        };
        assert_eq!(
            mutations(NO_REVIEW, describe("Old\ntext")).await,
            [(
                "updatePullRequest".to_owned(),
                json!({ "pullRequestId": "PR1", "body": "New" })
            )]
        );
        let gh = Recorder::answering(NO_REVIEW);
        assert!(gh.did(describe("Older")).await.is_err());
        assert!(gh.mutations().is_empty());
    }

    #[tokio::test]
    async fn threads_comments_and_files_are_named_by_their_ids() {
        let resolve = |resolved| PullAction::Resolve {
            thread: "T1".into(),
            resolved,
        };
        for (action, name, input) in [
            (
                PullAction::Reply {
                    thread: "T1".into(),
                    body: "Done".into(),
                },
                "addPullRequestReviewThreadReply",
                json!({ "pullRequestReviewThreadId": "T1", "body": "Done" }),
            ),
            (
                resolve(true),
                "resolveReviewThread",
                json!({ "threadId": "T1" }),
            ),
            (
                resolve(false),
                "unresolveReviewThread",
                json!({ "threadId": "T1" }),
            ),
            (
                PullAction::EditReviewComment {
                    comment: "C1".into(),
                    body: "Better".into(),
                },
                "updatePullRequestReviewComment",
                json!({ "pullRequestReviewCommentId": "C1", "body": "Better" }),
            ),
            (
                PullAction::DeleteReviewComment {
                    comment: "C1".into(),
                },
                "deletePullRequestReviewComment",
                json!({ "id": "C1" }),
            ),
            (
                PullAction::MarkViewed {
                    path: "a.rs".into(),
                    viewed: false,
                },
                "unmarkFileAsViewed",
                json!({ "pullRequestId": "PR1", "path": "a.rs" }),
            ),
        ] {
            assert_eq!(
                mutations(NO_REVIEW, action).await,
                [(name.to_owned(), input)]
            );
        }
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
