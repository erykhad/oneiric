//! A project's open pull requests and issues end to end (ADR 0032): a real
//! daemon in-process, a client following a project over the protocol, the
//! user's real `git` reading repositories in temporary folders, and a fake
//! `gh` that hands them out a page at a time by cursor, as GitHub does.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::open_items::{WireMoreItems, WireOpenItemKind, WireOpenItems};
use oneiric_protocol::{ProjectId, ServerMessage, WireCommand};
use oneiric_server::test_support::{FakeGh, IssueText, OpenPull, TestDaemon};

const PROJECT: ProjectId = ProjectId::new(1);

async fn connect(daemon: &TestDaemon) -> Client<()> {
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::FromStart)
        .await
        .unwrap();
    match client.next_message().await.unwrap() {
        Incoming::Message(ServerMessage::Snapshot { .. }) => client,
        other => panic!("expected the snapshot, got {other:?}"),
    }
}

fn git(dir: &Path, args: &[&str]) {
    let finished = Spawn::background(resolve_program("git").unwrap())
        .current_dir(dir)
        .args(args.iter().copied())
        .run()
        .unwrap();
    assert!(finished.success(), "git {args:?}: {finished:?}");
}

/// A repository at `<folder>/<name>` whose `origin` is `remote`.
fn repository(folder: &Path, name: &str, remote: &str) -> PathBuf {
    let root = folder.join(name);
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["remote", "add", "origin", remote]);
    root
}

async fn add_project(client: &mut Client<()>, root: &Path) {
    let command = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    client.send_command(command, ()).await.unwrap();
    loop {
        if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
            assert_eq!(reply, Reply::Accepted);
            return;
        }
    }
}

/// Wait (up to 30 s) for `project`'s open items as `wanted` has them.
async fn items_when(
    client: &mut Client<()>,
    project: ProjectId,
    wanted: impl Fn(&WireOpenItems) -> bool,
) -> WireOpenItems {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::OpenItems { project_id, items }) =
                client.next_message().await.unwrap()
                && project_id == project
                && wanted(&items)
            {
                return items;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .unwrap_or_else(|_| panic!("the items never came"))
}

fn issues(items: &WireOpenItems) -> Vec<u64> {
    items.issues.iter().map(|issue| issue.number).collect()
}

/// `acme/web`, with issues 1 to `count` and pull request 99 open.
fn gh_with_issues(count: u64) -> FakeGh {
    let gh = FakeGh::signed_in("octocat");
    for number in 1..=count {
        gh.add_issue("acme", "web", issue(number));
    }
    gh.add_open_pull(
        "acme",
        "web",
        OpenPull {
            number: 99,
            title: "Rate-limit /api/export".into(),
            url: "https://github.com/acme/web/pull/99".into(),
            branch: "rate-limit".into(),
            from_fork: false,
        },
    );
    gh
}

fn issue(number: u64) -> IssueText {
    IssueText {
        number,
        title: format!("Issue {number}"),
        url: format!("https://github.com/acme/web/issues/{number}"),
        body: String::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_projects_open_items_come_a_page_at_a_time() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path(), "web", "https://github.com/acme/web.git");
    let gh = gh_with_issues(25);
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    add_project(&mut client, &root).await;

    client.watch_open_items(Some(PROJECT)).await.unwrap();
    let first = items_when(&mut client, PROJECT, |_| true).await;
    assert_eq!(first.repository.as_ref().unwrap().name, "web");
    assert_eq!(first.pull_requests[0].number, 99);
    assert_eq!(first.more_pull_requests.total, 1);
    assert!(!first.more_pull_requests.more);
    assert_eq!(issues(&first), (16..=25).rev().collect::<Vec<_>>());
    let more = |more, loading| WireMoreItems {
        total: 25,
        more,
        loading,
    };
    assert_eq!(first.more_issues, more(true, false));

    // The next page follows the first, by GitHub's cursor; the client is
    // told while it is read.
    let kind = WireOpenItemKind::Issue;
    client.read_more_open_items(PROJECT, kind).await.unwrap();
    let loading = items_when(&mut client, PROJECT, |items| items.more_issues.loading).await;
    assert_eq!(issues(&loading).len(), 10);
    let two = items_when(&mut client, PROJECT, |items| items.issues.len() == 20).await;
    assert_eq!(issues(&two), (6..=25).rev().collect::<Vec<_>>());
    assert_eq!(two.more_issues, more(true, false));
    let asked = gh
        .pages()
        .into_iter()
        .find(|page| page.after.is_some())
        .unwrap();
    assert_eq!(
        (asked.kind, asked.first, asked.after),
        ("issues", 10, Some(16))
    );

    client.read_more_open_items(PROJECT, kind).await.unwrap();
    let all = items_when(&mut client, PROJECT, |items| items.issues.len() == 25).await;
    assert_eq!(all.more_issues, more(false, false));

    // Read again, what was listed stays, less what closed.
    gh.close_issue("acme", "web", 3);
    let closed = items_when(&mut client, PROJECT, |items| items.issues.len() == 24).await;
    assert!(!issues(&closed).contains(&3));
    assert_eq!(closed.more_issues.total, 24);

    // Following none asks GitHub nothing more.
    client.watch_open_items(None).await.unwrap();
    client.refresh_pull_requests().await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let asked = gh.pages().len();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(gh.pages().len(), asked);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_not_on_github_has_none_and_asks_github_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let elsewhere = repository(folder.path(), "app", "https://gitlab.com/acme/app.git");
    let plain = folder.path().join("notes");
    std::fs::create_dir_all(&plain).unwrap();
    let gh = gh_with_issues(1);
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    add_project(&mut client, &elsewhere).await;
    add_project(&mut client, &plain).await;

    for project in [1, 2].map(ProjectId::new) {
        client.watch_open_items(Some(project)).await.unwrap();
        let items = items_when(&mut client, project, |_| true).await;
        assert_eq!(items.repository, None);
        assert_eq!(items.problem, None);
        assert!(items.read_at_ms.is_some());
    }
    assert_eq!(gh.pages(), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_read_keeps_what_was_read_and_says_why() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path(), "web", "https://github.com/acme/web.git");
    let gh = gh_with_issues(2);
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    add_project(&mut client, &root).await;
    client.watch_open_items(Some(PROJECT)).await.unwrap();
    items_when(&mut client, PROJECT, |_| true).await;

    gh.set_failing(Some("error connecting to api.github.com\n"));
    let failed = items_when(&mut client, PROJECT, |items| items.problem.is_some()).await;
    assert_eq!(
        failed.problem.as_deref(),
        Some("error connecting to api.github.com")
    );
    assert_eq!(issues(&failed), [2, 1]);

    gh.set_failing(None);
    items_when(&mut client, PROJECT, |items| items.problem.is_none()).await;
}

/// Going back to a project lists as much of it as before, and what was read
/// before while GitHub cannot be reached.
#[tokio::test(flavor = "multi_thread")]
async fn going_back_to_a_project_keeps_what_was_read_of_it() {
    let folder = tempfile::tempdir().unwrap();
    let web = repository(folder.path(), "web", "https://github.com/acme/web.git");
    let other = repository(folder.path(), "app", "https://github.com/acme/app.git");
    let gh = gh_with_issues(25);
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    add_project(&mut client, &web).await;
    add_project(&mut client, &other).await;
    let kind = WireOpenItemKind::Issue;
    let second = ProjectId::new(2);

    client.watch_open_items(Some(PROJECT)).await.unwrap();
    items_when(&mut client, PROJECT, |_| true).await;
    client.read_more_open_items(PROJECT, kind).await.unwrap();
    items_when(&mut client, PROJECT, |items| items.issues.len() == 20).await;

    client.watch_open_items(Some(second)).await.unwrap();
    items_when(&mut client, second, |_| true).await;
    client.watch_open_items(Some(PROJECT)).await.unwrap();
    let back = items_when(&mut client, PROJECT, |_| true).await;
    assert_eq!(issues(&back), (6..=25).rev().collect::<Vec<_>>());
    assert!(back.more_issues.more && !back.more_issues.loading);

    client.watch_open_items(Some(second)).await.unwrap();
    items_when(&mut client, second, |_| true).await;
    gh.set_failing(Some("error connecting to api.github.com\n"));
    client.watch_open_items(Some(PROJECT)).await.unwrap();
    let offline = items_when(&mut client, PROJECT, |_| true).await;
    assert!(offline.problem.is_some());
    assert_eq!(issues(&offline), (6..=25).rev().collect::<Vec<_>>());
}
