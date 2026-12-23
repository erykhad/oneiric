//! Each provider's setup over the protocol: a real daemon in-process
//! (`TestDaemon`, Claude's setup read from a fake instead of the real
//! `claude`), a real client.
//!
//! These assert `oneiric-server`'s behaviour (what it sends a client that
//! watches the providers, and what the settings give the check) as much as
//! this client's; they live here because they need a client on the other
//! end.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::time::Duration;

use oneiric_client::{Client, Incoming, Resume};
use oneiric_protocol::ServerMessage;
use oneiric_protocol::providers::{
    WireFoundBy, WireMissing, WireModel, WireProgram, WireProviderStatus, WireSignIn, WireVersion,
};
use oneiric_protocol::usage::WireProvider;
use oneiric_server::test_support::{
    ClaudeConfig, ClaudeStatus, FakeStatus, FindError, FoundBy, ModelInfo, Program, SignIn,
    TestDaemon, Version, VersionStatus,
};

fn ready(plan: &str) -> ClaudeStatus {
    ClaudeStatus {
        program: Program::Found {
            path: PathBuf::from("C:/Users/u/.local/bin/claude.exe"),
            found_by: FoundBy::InstallFolder,
            version: Ok(VersionStatus::Tested(Version::new(2, 1, 352))),
        },
        sign_in: SignIn::Plan(plan.into()),
        models: vec![ModelInfo {
            efforts: Vec::new(),
            resolved: None,
            value: "opus".into(),
            display_name: "Opus".into(),
            description: Some("Opus 5.5 · For complex work".into()),
            default: false,
        }],
    }
}

/// The providers the daemon says it has, next.
async fn providers_within(client: &mut Client<()>) -> Vec<WireProviderStatus> {
    let next = tokio::time::timeout(Duration::from_secs(10), client.next_message());
    match next
        .await
        .unwrap_or_else(|_| panic!("no message within 10 s"))
    {
        Ok(Incoming::Message(ServerMessage::Providers { providers })) => providers,
        other => panic!("expected the providers, got {other:?}"),
    }
}

/// Claude's setup, next: the one provider the daemon has.
async fn status_within(client: &mut Client<()>) -> WireProviderStatus {
    match &providers_within(client).await[..] {
        [claude] if claude.provider == WireProvider::Claude => claude.clone(),
        other => panic!("expected Claude alone, got {other:?}"),
    }
}

/// The next status that has ended a check.
async fn checked_within(client: &mut Client<()>) -> WireProviderStatus {
    loop {
        let status = status_within(client).await;
        if !status.checking && status.program != WireProgram::Unchecked {
            return status;
        }
    }
}

async fn watching(daemon: &TestDaemon) -> Client<()> {
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client.watch_providers().await.unwrap();
    client
}

#[tokio::test]
async fn a_watching_client_gets_claudes_setup_as_checked() {
    let fake = FakeStatus::new(ready("Claude Pro"));
    let daemon = TestDaemon::start_with_provider_status(fake.clone()).await;
    let mut client = watching(&daemon).await;

    let status = checked_within(&mut client).await;
    assert_eq!(status.provider, WireProvider::Claude);
    assert_eq!(status.checked_at_ms, Some(1_000));
    assert_eq!(
        status.program,
        WireProgram::Found {
            path: "C:/Users/u/.local/bin/claude.exe".into(),
            found_by: WireFoundBy::InstallFolder,
            version: WireVersion::Tested {
                version: "2.1.352".into(),
            },
        }
    );
    assert_eq!(
        status.sign_in,
        WireSignIn::Plan {
            plan: "Claude Pro".into(),
        }
    );
    // The models claude offers come with it, as it names them.
    assert_eq!(
        status.models,
        [WireModel {
            efforts: Vec::new(),
            value: "opus".into(),
            label: "Opus".into(),
            description: Some("Opus 5.5 · For complex work".into()),
            default: false,
        }]
    );
    assert_eq!(fake.checks(), [ClaudeConfig::default()]);
}

#[tokio::test]
async fn checking_again_reports_what_changed() {
    let fake = FakeStatus::new(ClaudeStatus {
        program: Program::Missing {
            error: FindError::NotInstalled,
            explicit: None,
        },
        sign_in: SignIn::Unknown,
        models: Vec::new(),
    });
    let daemon = TestDaemon::start_with_provider_status(fake.clone()).await;
    let mut client = watching(&daemon).await;
    let missing = checked_within(&mut client).await;
    assert_eq!(
        missing.program,
        WireProgram::Missing {
            reason: WireMissing::NotInstalled,
            path: None,
        }
    );

    // The user installs claude and signs in, then asks again.
    fake.set(ready("Claude Max"));
    client.check_providers().await.unwrap();
    // A check this quick may reach the client as its result alone.
    let found = loop {
        let status = checked_within(&mut client).await;
        if status.sign_in != WireSignIn::Unknown {
            break status;
        }
    };
    assert_eq!(
        found.sign_in,
        WireSignIn::Plan {
            plan: "Claude Max".into(),
        }
    );
    assert_eq!(fake.checks().len(), 2);
}

#[tokio::test]
async fn a_path_in_the_settings_is_checked_at_once() {
    let fake = FakeStatus::new(ready("Claude Pro"));
    let daemon = TestDaemon::start_with_provider_status(fake.clone()).await;
    let mut client = watching(&daemon).await;
    checked_within(&mut client).await;

    std::fs::write(
        daemon.settings_file(),
        r#"{ "providers": { "claude": { "path": "D:/tools/claude.exe" } } }"#,
    )
    .unwrap();
    checked_within(&mut client).await;
    assert_eq!(
        fake.checks(),
        [
            ClaudeConfig::default(),
            ClaudeConfig {
                path: Some(PathBuf::from("D:/tools/claude.exe")),
                ..ClaudeConfig::default()
            },
        ]
    );
}

#[tokio::test]
async fn a_second_client_gets_the_last_check_without_another() {
    let fake = FakeStatus::new(ready("Claude Pro"));
    let daemon = TestDaemon::start_with_provider_status(fake.clone()).await;
    let mut first = watching(&daemon).await;
    checked_within(&mut first).await;

    let mut second = watching(&daemon).await;
    let status = status_within(&mut second).await;
    assert!(!status.checking);
    assert_eq!(
        status.sign_in,
        WireSignIn::Plan {
            plan: "Claude Pro".into(),
        }
    );
    assert_eq!(fake.checks().len(), 1);
}

/// The daemon says which providers it has, in their order: today Claude
/// alone, whatever its setup.
#[tokio::test]
async fn the_daemon_lists_the_providers_it_has() {
    let daemon = TestDaemon::start_with_provider_status(FakeStatus::not_installed()).await;
    let mut client = watching(&daemon).await;
    let listed: Vec<WireProvider> = providers_within(&mut client)
        .await
        .iter()
        .map(|status| status.provider)
        .collect();
    assert_eq!(listed, [WireProvider::Claude]);
}
