//! Asking `claude` for the plan's usage, start to finish: a session with no
//! prompt (no model request is made), `initialize`, `get_usage`, shut
//! down. T3 Code does the same through the Agent SDK
//! (`probeClaudeCapabilities` in `apps/server/src/provider/ClaudeProvider.ts`).

use std::ffi::OsString;
use std::path::Path;

use crate::binary::{Claude, VersionStatus};
use crate::control::{Initialized, Usage};
use crate::session::{ControlError, Session, SpawnError};
use crate::spawn::SessionOptions;

/// What a usage probe learned.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageProbe {
    /// How `claude`'s version compared with the tested range.
    pub version: VersionStatus,
    /// The `initialize` answer (account kind, capabilities).
    pub initialized: Initialized,
    pub usage: Usage,
}

/// Why a usage probe failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProbeError {
    #[error(transparent)]
    Spawn(#[from] SpawnError),
    /// A control request failed; `stderr` is what `claude` last wrote
    /// there (say, why it exited).
    #[error("{error}")]
    Control {
        error: ControlError,
        stderr: Vec<String>,
    },
}

/// The probe's flags: no transcript left behind, no MCP servers (only the
/// empty list given), and no hooks (a user's `SessionStart` hook would run
/// on every probe).
fn probe_args() -> Vec<OsString> {
    [
        "--no-session-persistence",
        "--strict-mcp-config",
        "--mcp-config",
        r#"{"mcpServers":{}}"#,
        "--settings",
        r#"{"disableAllHooks":true}"#,
    ]
    .map(OsString::from)
    .into()
}

/// The probe's variables, as T3 Code sets them: no claude.ai MCP
/// connectors, and no connecting to or installing into an IDE.
fn probe_env() -> Vec<(OsString, OsString)> {
    [
        ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
        ("CLAUDE_CODE_AUTO_CONNECT_IDE", "0"),
        ("CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL", "1"),
    ]
    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
    .into()
}

/// How a probe's `claude` starts: in `home`, with the probe's flags and
/// variables.
fn probe_options(home: &Path) -> SessionOptions {
    SessionOptions {
        cwd: home.to_owned(),
        args: probe_args(),
        env: probe_env(),
    }
}

/// Start `claude` in `home` (the user's home folder, as for a thread in no
/// project), ask for the plan's usage, and shut it down. The process is
/// stopped whether or not the requests succeed.
pub async fn probe_usage(claude: &Claude, home: &Path) -> Result<UsageProbe, ProbeError> {
    let session = Session::spawn(claude, &probe_options(home)).await?;
    let version = session.version().cloned();
    let asked = ask(&session).await;
    if let Err(err) = session.shutdown().await {
        tracing::warn!(%err, "stopping the usage probe's claude failed");
    }
    let (initialized, usage) = asked?;
    match version {
        Some(version) => Ok(UsageProbe {
            version,
            initialized,
            usage,
        }),
        None => Err(ProbeError::Spawn(SpawnError::Start(
            "the session has no process".into(),
        ))),
    }
}

/// Start a `claude` whose version was already checked in `home`, as
/// [`probe_usage`] does, send `initialize` alone (what it says about the
/// account), and shut it down.
pub(crate) async fn probe_account(
    claude: &Claude,
    version: VersionStatus,
    home: &Path,
) -> Result<Initialized, ProbeError> {
    let session = Session::spawn_checked(claude, &probe_options(home), version)?;
    let asked = session
        .initialize()
        .await
        .map_err(|error| ProbeError::Control {
            error,
            stderr: session.stderr_tail(),
        });
    if let Err(err) = session.shutdown().await {
        tracing::warn!(%err, "stopping the status check's claude failed");
    }
    asked
}

/// `initialize`, then `get_usage`.
async fn ask(session: &Session) -> Result<(Initialized, Usage), ProbeError> {
    let control = |error| ProbeError::Control {
        error,
        stderr: session.stderr_tail(),
    };
    let initialized = session.initialize().await.map_err(control)?;
    let usage = session.get_usage().await.map_err(control)?;
    Ok((initialized, usage))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::replay::{self, Step};

    #[test]
    fn the_probe_keeps_mcp_servers_hooks_and_transcripts_out() {
        let args: Vec<String> = probe_args()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let mcp = args.iter().position(|a| a == "--mcp-config").unwrap();
        let mcp: Value = serde_json::from_str(&args[mcp + 1]).unwrap();
        assert_eq!(mcp, json!({"mcpServers": {}}));
        let settings = args.iter().position(|a| a == "--settings").unwrap();
        let settings: Value = serde_json::from_str(&args[settings + 1]).unwrap();
        assert_eq!(settings, json!({"disableAllHooks": true}));
        assert!(args.contains(&"--strict-mcp-config".to_owned()));
        assert!(args.contains(&"--no-session-persistence".to_owned()));
    }

    /// The first process of plain-turn.jsonl up to its `initialize`
    /// answer, then a `get_usage` exchange written from the SDK's type.
    /// Switch to the recording of `get_usage` once it is in
    /// `fixtures/claude-code/`.
    fn script() -> Vec<Step> {
        let mut steps: Vec<Step> = replay::load("2.1.352", "plain-turn", 0)
            .into_iter()
            .take_while(|step| !matches!(step, Step::In(line) if line["type"] == "user"))
            .collect();
        steps.push(Step::In(json!({
            "type": "control_request", "request_id": "req_2",
            "request": {"subtype": "get_usage", "skip_behaviors": true}
        })));
        steps.push(Step::Out(
            json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": "req_2",
                "response": crate::control::tests::usage_answer()}})
            .to_string(),
        ));
        steps
    }

    #[tokio::test]
    async fn the_probe_initializes_then_asks_for_usage() {
        let (transport, player) = replay::play(script());
        let session = Session::over(transport);
        let (initialized, usage) = ask(&session).await.unwrap();
        assert_eq!(
            initialized.account.unwrap().subscription_type.as_deref(),
            Some("Claude Pro")
        );
        assert_eq!(usage.subscription_type.as_deref(), Some("pro"));
        session.shutdown().await.unwrap();
        let report = player.await.unwrap();
        assert_eq!(report.mismatch, None);
        assert_eq!((report.matched, report.unreached), (2, 0));
    }

    #[tokio::test]
    async fn a_failed_request_fails_the_probe() {
        let mut steps = script();
        steps.truncate(steps.len() - 1);
        let (transport, player) = replay::play(steps);
        let mut session = Session::over(transport);
        session.set_request_timeout(std::time::Duration::from_millis(200));
        let err = ask(&session).await.unwrap_err();
        assert!(
            matches!(
                err,
                ProbeError::Control {
                    error: ControlError::Timeout { .. } | ControlError::Closed { .. },
                    ..
                }
            ),
            "{err:?}"
        );
        session.shutdown().await.unwrap();
        player.await.unwrap();
    }
}
