//! The allow rules Claude keeps in the folders threads run in (ADR 0013),
//! read and removed through the protocol: a real daemon in-process, whose
//! home folder is a temporary one, never the user's.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_protocol::providers::{WireAllowRule, WireAllowRules};
use oneiric_protocol::{ProjectId, ServerMessage, WireCommand};
use oneiric_server::test_support::TestDaemon;

/// Write `allow` as the allow rules of `folder`'s local settings, beside
/// another setting that must survive a removal.
fn settings_with(folder: &Path, allow: &[&str]) {
    let claude = folder.join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    let settings = serde_json::json!({
        "permissions": {"allow": allow},
        "outputStyle": "Explanatory",
    });
    std::fs::write(
        claude.join("settings.local.json"),
        serde_json::to_string_pretty(&settings).unwrap(),
    )
    .unwrap();
}

fn allow_of(folder: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(folder.join(".claude").join("settings.local.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

async fn connect(daemon: &TestDaemon) -> Client<()> {
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::FromStart)
        .await
        .unwrap();
    // The snapshot first.
    client.next_message().await.unwrap();
    client
}

async fn next_rules(client: &mut Client<()>) -> WireAllowRules {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::AllowRules(rules)) =
                client.next_message().await.unwrap()
            {
                return rules;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("the daemon never sent the allow rules"))
}

fn rule(project: Option<u64>, folder: &Path, rule: &str, label: &str) -> WireAllowRule {
    WireAllowRule {
        project_id: project.map(ProjectId::new),
        project_name: project.map(|_| {
            folder
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        }),
        folder: folder.display().to_string(),
        rule: rule.into(),
        label: label.into(),
    }
}

#[tokio::test]
async fn the_rules_of_every_project_and_the_home_folder_are_listed_and_one_can_go() {
    let daemon = TestDaemon::start().await;
    let project = tempfile::tempdir().unwrap();
    settings_with(project.path(), &["Bash(pnpm add:*)", "Bash(cargo test *)"]);
    settings_with(&daemon.home(), &["WebFetch(domain:docs.rs)"]);
    let mut client = connect(&daemon).await;
    client
        .send_command(
            WireCommand::CreateProject {
                root: project.path().display().to_string(),
                name: None,
            },
            (),
        )
        .await
        .unwrap();
    let created = loop {
        if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
            break reply;
        }
    };
    assert_eq!(created, Reply::Accepted);

    client.read_allow_rules().await.unwrap();
    assert_eq!(
        next_rules(&mut client).await,
        WireAllowRules {
            rules: vec![
                rule(Some(1), project.path(), "Bash(pnpm add:*)", "pnpm add"),
                rule(Some(1), project.path(), "Bash(cargo test *)", "cargo test"),
                rule(None, &daemon.home(), "WebFetch(domain:docs.rs)", "docs.rs"),
            ],
            problems: Vec::new(),
        }
    );

    let folder = project.path().display().to_string();
    client
        .remove_allow_rule(&folder, "Bash(pnpm add:*)")
        .await
        .unwrap();
    let after = next_rules(&mut client).await;
    assert_eq!(
        after.rules,
        [
            rule(Some(1), project.path(), "Bash(cargo test *)", "cargo test"),
            rule(None, &daemon.home(), "WebFetch(domain:docs.rs)", "docs.rs"),
        ]
    );
    assert_eq!(
        allow_of(project.path()),
        serde_json::json!({
            "permissions": {"allow": ["Bash(cargo test *)"]},
            "outputStyle": "Explanatory",
        })
    );
    // Gone already: the reply says nothing was removed.
    client
        .remove_allow_rule(&folder, "Bash(pnpm add:*)")
        .await
        .unwrap();
    let again = next_rules(&mut client).await;
    assert_eq!(again.rules, after.rules);
    assert!(
        again.problems.len() == 1 && again.problems[0].contains("no longer"),
        "{:?}",
        again.problems
    );
}

/// The daemon edits only the folders threads run in, whatever a client
/// names.
#[tokio::test]
async fn a_folder_threads_do_not_run_in_is_refused() {
    let daemon = TestDaemon::start().await;
    let elsewhere = tempfile::tempdir().unwrap();
    settings_with(elsewhere.path(), &["Bash(rm:*)"]);
    let mut client = connect(&daemon).await;
    client
        .remove_allow_rule(&elsewhere.path().display().to_string(), "Bash(rm:*)")
        .await
        .unwrap();
    let reply = next_rules(&mut client).await;
    assert_eq!(reply.problems.len(), 1, "{reply:?}");
    assert!(
        reply.problems[0].contains("not a folder"),
        "{:?}",
        reply.problems
    );
    assert_eq!(
        allow_of(elsewhere.path())["permissions"]["allow"],
        serde_json::json!(["Bash(rm:*)"])
    );
}

/// A folder whose settings Claude could not read either is a problem to
/// show, not an empty list.
#[tokio::test]
async fn settings_that_cannot_be_read_are_a_problem() {
    let daemon = TestDaemon::start().await;
    let claude = daemon.home().join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(claude.join("settings.local.json"), "{ not json").unwrap();
    let mut client = connect(&daemon).await;
    client.read_allow_rules().await.unwrap();
    let reply = next_rules(&mut client).await;
    assert_eq!(reply.rules, []);
    assert_eq!(reply.problems.len(), 1, "{reply:?}");
}
