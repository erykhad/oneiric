//! The git button's GitHub steps end to end (ADR 0019): a real daemon
//! in-process, a client speaking the protocol, the user's real `git`
//! committing, pushing and pulling in temporary repositories, a fake `gh`
//! answering as the real one does (`oneiric_github::testing::FakeGh`,
//! so GitHub is never called) and a fake `claude` drafting the text
//! (never a real model call).
//!
//! The repositories' `origin` is `https://github.com/octo/app.git`, which
//! git rewrites (`url.<folder>.insteadOf`) to a bare repository in the
//! temporary folder: the daemon sees a GitHub remote, and git pushes
//! nowhere but the folder.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::git::{
    WireGitAction, WireGitRun, WireGitRunState, WireGitStep, WireMergeMethod, WirePullRequestText,
    WireUpdateMethod,
};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand, WireThread};
use oneiric_server::test_support::{
    FakeClaude, FakeGh, PrState, PullRequest, Recorded, TestDaemon, draft_output,
};

const VERSION: &str = "2.1.352";

async fn connect(daemon: &TestDaemon) -> Client<()> {
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::FromStart)
        .await
        .unwrap();
    match client.next_message().await.unwrap() {
        Incoming::Message(ServerMessage::Snapshot { .. }) => client,
        other => panic!("expected the snapshot, got {other:?}"),
    }
}

/// Wait (up to 30 s) for the reply to what was just sent.
async fn reply(client: &mut Client<()>) -> Reply {
    let wait = async {
        loop {
            if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
                return reply;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("no reply")
}

async fn send(client: &mut Client<()>, command: WireCommand) -> Reply {
    client.send_command(command, ()).await.unwrap();
    reply(client).await
}

/// Wait (up to 60 s) for thread `id`'s git action to end, and return it.
async fn ended(client: &mut Client<()>, id: ThreadId) -> WireGitRun {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && let Some(run) = ended_run(&thread)
            {
                return run;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(60), wait)
        .await
        .expect("the git action never ended")
}

fn ended_run(thread: &WireThread) -> Option<WireGitRun> {
    let run = thread.git.as_deref()?;
    (run.outcome != WireGitRunState::Running).then(|| run.clone())
}

fn git(dir: &Path, args: &[&str]) -> String {
    let finished = Spawn::background(resolve_program("git").unwrap())
        .current_dir(dir)
        .args(args.iter().copied())
        .run()
        .unwrap();
    assert!(finished.success(), "git {args:?}: {finished:?}");
    String::from_utf8(finished.stdout).unwrap()
}

/// `<folder>` with `octo/app.git`, a bare repository standing in for
/// GitHub's, and git told to find `https://github.com/` there.
fn github_in(folder: &Path) -> PathBuf {
    let origin = folder.join("octo").join("app.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "main"]);
    origin
}

/// Rewrite `https://github.com/` to `folder` in `repo`'s own config.
fn point_at(repo: &Path, folder: &Path) {
    let base = format!("{}/", folder.to_str().unwrap().replace('\\', "/"));
    git(
        repo,
        &[
            "config",
            &format!("url.{base}.insteadOf"),
            "https://github.com/",
        ],
    );
}

/// A repository at `<folder>/app` with one commit on `main` pushed to
/// "GitHub", then on branch `eng-412`.
fn repository(folder: &Path) -> PathBuf {
    github_in(folder);
    let root = folder.join("app");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "user.name", "Test"]);
    point_at(&root, folder);
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    git(
        &root,
        &["remote", "add", "origin", "https://github.com/octo/app.git"],
    );
    git(&root, &["push", "-q", "-u", "origin", "main"]);
    // So `origin/HEAD` names the default branch, as after a clone.
    git(&root, &["remote", "set-head", "origin", "main"]);
    git(&root, &["switch", "-q", "-c", "eng-412"]);
    root
}

async fn thread_in(client: &mut Client<()>, root: &Path) -> ThreadId {
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, project).await, Reply::Accepted);
    let thread = WireCommand::CreateThread {
        title: "t".into(),
        project_id: Some(ProjectId::new(1)),
    };
    match send(client, thread).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

fn claude(reply: &str) -> FakeClaude {
    FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]).drafting(draft_output(reply))
}

fn run(thread: ThreadId, action: WireGitAction, title: Option<&str>) -> WireCommand {
    WireCommand::RunGitAction {
        thread_id: thread,
        action,
        message: None,
        new_branch: false,
        pull_request: title.map(|title| WirePullRequestText {
            title: title.into(),
            body: "## Summary\n\n- Ten a minute".into(),
            draft: false,
        }),
    }
}

fn open_pull(number: u64) -> PullRequest {
    PullRequest {
        number,
        title: format!("PR {number}"),
        url: format!("https://github.com/octo/app/pull/{number}"),
        state: PrState::Open,
        review: None,
        checks: None,
        base_branch: "main".into(),
        merge_state: None,
    }
}

/// One click commits, pushes and opens the pull request with the title
/// the user kept; a client watching GitHub sees it at once.
#[tokio::test]
async fn commit_push_and_open_pr_runs_as_one_action() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    std::fs::write(root.join("limit.rs"), "fn limit() {}\n").unwrap();
    let gh = FakeGh::signed_in("octocat");
    gh.set_next_number(131);
    let daemon =
        TestDaemon::start_on_disk_with_claude_and_github(claude("Add a limiter"), gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;
    client.watch_github().await.unwrap();

    let reply = send(
        &mut client,
        run(
            thread,
            WireGitAction::CommitPushAndOpenPullRequest,
            Some("Rate-limit exports"),
        ),
    )
    .await;
    assert_eq!(reply, Reply::Accepted);
    let ran = ended(&mut client, thread).await;
    assert_eq!(ran.outcome, WireGitRunState::Succeeded, "{ran:?}");
    assert!(
        matches!(
            &ran.steps[..],
            [
                WireGitStep::Committed { subject, .. },
                WireGitStep::Pushed { branch, .. },
                WireGitStep::PullRequestOpened { number: 131, url },
            ] if subject == "Add a limiter"
                && branch == "eng-412"
                && url == "https://github.com/octo/app/pull/131"
        ),
        "{ran:?}"
    );
    let create = gh
        .pr_commands()
        .into_iter()
        .find(|command| command[0] == "create")
        .unwrap();
    assert_eq!(
        create,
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
            "## Summary\n\n- Ten a minute",
        ]
    );
    let origin = folder.path().join("octo").join("app.git");
    assert_eq!(
        git(&origin, &["log", "-1", "--format=%s", "eng-412"]).trim(),
        "Add a limiter"
    );
    // The monitor reads GitHub again, and the client sees the pull request.
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::Github(github)) =
                client.next_message().await.unwrap()
                && github.on_github.contains(&thread)
                && github
                    .pull_requests
                    .iter()
                    .any(|pr| pr.thread_id == thread && pr.pull_request.number == 131)
            {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("the new pull request never showed");
}

/// A branch that already has a pull request open gets no second one: the
/// action says which is open, and succeeds.
#[tokio::test]
async fn a_pull_request_already_open_is_found_not_opened_again() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    std::fs::write(root.join("limit.rs"), "fn limit() {}\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "Add a limiter"]);
    git(&root, &["push", "-q", "-u", "origin", "eng-412"]);
    let gh = FakeGh::signed_in("octocat");
    gh.set_pull_request("octo", "app", "eng-412", Some(open_pull(7)));
    let daemon = TestDaemon::start_on_disk_with_claude_and_github(claude("x"), gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;

    send(
        &mut client,
        run(thread, WireGitAction::PushAndOpenPullRequest, Some("Again")),
    )
    .await;
    let ran = ended(&mut client, thread).await;
    assert_eq!(ran.outcome, WireGitRunState::Succeeded, "{ran:?}");
    assert!(matches!(
        ran.steps.last(),
        Some(WireGitStep::PullRequestFound { number: 7, .. })
    ));
    assert!(gh.pr_commands().is_empty(), "nothing was opened");
}

/// Updating the branch has GitHub rebase it onto main (the fake plays
/// GitHub by force-pushing the rebased branch), then pulls it here over
/// the old commits; nothing is force-pushed from here.
#[tokio::test]
async fn update_branch_has_github_rebase_it_then_pulls_it() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    std::fs::write(root.join("limit.rs"), "fn limit() {}\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "Add a limiter"]);
    git(&root, &["push", "-q", "-u", "origin", "eng-412"]);
    // Main moves on elsewhere.
    let other = folder.path().join("other");
    let origin = folder.path().join("octo").join("app.git");
    git(
        folder.path(),
        &["clone", "-q", origin.to_str().unwrap(), "other"],
    );
    git(&other, &["config", "user.email", "o@example.com"]);
    git(&other, &["config", "user.name", "Other"]);
    std::fs::write(other.join("main.rs"), "fn main() {}\n").unwrap();
    git(&other, &["add", "."]);
    git(&other, &["commit", "-q", "-m", "Main moves on"]);
    git(&other, &["push", "-q", "origin", "main"]);

    let gh = FakeGh::signed_in("octocat");
    gh.set_pull_request("octo", "app", "eng-412", Some(open_pull(131)));
    let github = other.clone();
    gh.on_update_branch(move |repo, branch, rebase| {
        assert_eq!((repo, branch, rebase), ("octo/app", "eng-412", true));
        git(&github, &["fetch", "-q", "origin"]);
        git(&github, &["switch", "-q", "eng-412"]);
        git(&github, &["rebase", "-q", "origin/main"]);
        git(&github, &["push", "-q", "--force", "origin", "eng-412"]);
    });
    let daemon = TestDaemon::start_on_disk_with_claude_and_github(claude("x"), gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;

    send(&mut client, run(thread, WireGitAction::UpdateBranch, None)).await;
    let ran = ended(&mut client, thread).await;
    assert_eq!(ran.outcome, WireGitRunState::Succeeded, "{ran:?}");
    assert_eq!(
        ran.steps,
        [
            WireGitStep::BranchUpdated {
                number: 131,
                method: WireUpdateMethod::Rebase,
            },
            WireGitStep::Pulled { commits: 2 },
        ]
    );
    assert_eq!(
        git(&root, &["log", "--format=%s"])
            .lines()
            .collect::<Vec<_>>(),
        ["Add a limiter", "Main moves on", "first"]
    );
}

/// Merging is refused by GitHub while branch protection blocks it, in
/// GitHub's words; once it lets it through, the pull request is merged.
#[tokio::test]
async fn a_blocked_merge_says_why_and_a_clear_one_merges() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    git(&root, &["push", "-q", "-u", "origin", "eng-412"]);
    let gh = FakeGh::signed_in("octocat");
    gh.set_pull_request("octo", "app", "eng-412", Some(open_pull(131)));
    gh.block_merges(Some(
        "X Pull request octo/app#131 is not mergeable: the base branch policy prohibits the merge.\n\
         To have the pull request merged after all the requirements have been met, add the `--auto` flag.",
    ));
    let daemon = TestDaemon::start_on_disk_with_claude_and_github(claude("x"), gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;

    send(
        &mut client,
        run(thread, WireGitAction::SquashAndMerge, None),
    )
    .await;
    let ran = ended(&mut client, thread).await;
    assert_eq!(
        ran.outcome,
        WireGitRunState::Failed {
            message: "GitHub will not merge it yet: Pull request octo/app#131 is not mergeable: \
                      the base branch policy prohibits the merge."
                .into()
        }
    );
    gh.block_merges(None);
    send(
        &mut client,
        run(thread, WireGitAction::RebaseAndMerge, None),
    )
    .await;
    let ran = ended(&mut client, thread).await;
    assert_eq!(ran.outcome, WireGitRunState::Succeeded, "{ran:?}");
    assert_eq!(
        ran.steps,
        [WireGitStep::PullRequestMerged {
            number: 131,
            method: WireMergeMethod::Rebase,
        }]
    );
    assert_eq!(
        gh.pr_commands().last().unwrap(),
        &["merge", "-R", "octo/app", "131", "--rebase"]
    );
    assert_eq!(
        gh.pull_request("octo", "app", "eng-412").unwrap().state,
        PrState::Merged
    );
}

/// Without `gh`, or signed out, the action stops before GitHub and says
/// what to run; a branch with no pull request has nothing to merge.
#[tokio::test]
async fn no_gh_or_no_sign_in_or_no_pull_request_say_what_is_missing() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    git(&root, &["push", "-q", "-u", "origin", "eng-412"]);
    for (gh, said) in [
        (FakeGh::not_installed(), "gh, was not found"),
        (FakeGh::signed_out(), "run gh auth login"),
        (
            FakeGh::signed_in("octocat"),
            "eng-412 has no open pull request",
        ),
    ] {
        let daemon = TestDaemon::start_on_disk_with_claude_and_github(claude("x"), gh).await;
        let mut client = connect(&daemon).await;
        let thread = thread_in(&mut client, &root).await;
        send(&mut client, run(thread, WireGitAction::MergeCommit, None)).await;
        let ran = ended(&mut client, thread).await;
        assert!(
            matches!(&ran.outcome, WireGitRunState::Failed { message } if message.contains(said)),
            "{said}: {ran:?}"
        );
    }
}

/// The dialog's title and description come from a small model, from the
/// branch's commits and changes against the default branch.
#[tokio::test]
async fn a_pull_request_is_drafted_from_the_branch() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    std::fs::write(root.join("limit.rs"), "fn limit() {}\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "Add a limiter"]);
    std::fs::write(root.join("notes.md"), "wip\n").unwrap();
    let fake = claude("Rate-limit exports\n\n## Summary\n\n- Ten a minute");
    let daemon =
        TestDaemon::start_on_disk_with_claude_and_github(fake.clone(), FakeGh::default()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;

    client.draft_pull_request(thread, ()).await.unwrap();
    assert_eq!(
        reply(&mut client).await,
        Reply::PullRequestDraft {
            title: "Rate-limit exports".into(),
            base: "main".into(),
            body: "## Summary\n\n- Ten a minute".into(),
        }
    );
    let prompt = fake.drafts().last().unwrap().prompt.clone();
    assert!(prompt.contains("would merge into main"), "{prompt}");
    assert!(prompt.contains("Add a limiter"), "{prompt}");
    assert!(
        prompt.contains("notes.md"),
        "uncommitted files too: {prompt}"
    );
}
