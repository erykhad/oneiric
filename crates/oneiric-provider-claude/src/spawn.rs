//! How a `claude` session is started: its arguments and environment.

use std::ffi::OsString;
use std::path::PathBuf;

use oneiric_process::Spawn;

/// The flags every session gets, before the caller's own: print mode with
/// stream-json both ways (`--verbose` is required with stream-json
/// output). A thread's run adds its own (`RunOptions::args`).
pub(crate) const BASE_ARGS: [&str; 6] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
];

/// Inherited variables that are removed: the ones a Claude Code session
/// sets for the processes it runs, read from one (2.1.352). They describe
/// that session, not the user's setup, and a `claude` started with them
/// would take itself for its child: nested (`CLAUDECODE`), hosted by it
/// (`CLAUDE_CODE_ENTRYPOINT`, `CLAUDE_AGENT_SDK_VERSION`), joining its
/// session, task list, notes or messaging channel (the `*_SESSION*`,
/// `TASK_LIST_ID`, `CHILD_NOTES_DIR`, `MESSAGING_*`, `CLAUDE_PID`), its
/// IDE (`CLAUDE_CODE_SSE_PORT`) or its settings (`CLAUDE_EFFORT`,
/// `CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS`, `CLAUDE_CODE_EXECPATH`).
/// The daemon inherits them when it is started from such a session (in
/// development) or a shell one left. Every other variable stays, so the
/// user's own setup (`CLAUDE_CONFIG_DIR`, `CLAUDE_CODE_USE_BEDROCK`,
/// `CLAUDE_CODE_USE_VERTEX`, `CLAUDE_CODE_GIT_BASH_PATH`, `ANTHROPIC_*`,
/// …) reaches `claude` as it would in a terminal.
const REMOVED_ENV: [&str; 18] = [
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_AGENT_SDK_VERSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_TASK_LIST_ID",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_PID",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_EFFORT",
    "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
    "CLAUDE_CODE_EXECPATH",
    // Re-runs the session's interrupted turn by itself: set only for a
    // thread's run that asks for it (`RunOptions::resume_interrupted_turn`),
    // never inherited by every claude.
    "CLAUDE_CODE_RESUME_INTERRUPTED_TURN",
    "CLAUDE_CODE_RESUME_REASON",
    // Set below for every claude the adapter starts; removed first so an
    // inherited value never wins.
    "CLAUDE_CODE_SDK_READS_SESSION_STATE",
];

/// The variables a Claude Code session sets for what it runs, for
/// whatever else a daemon started from one runs for the user (a terminal):
/// a `claude` typed there is no child of that session.
pub fn hosted_session_env() -> &'static [&'static str] {
    &REMOVED_ENV
}

/// What every `claude` the adapter starts gets set.
///
/// - `CLAUDE_CODE_SDK_READS_SESSION_STATE=1`: `claude` sends
///   `system/session_state_changed` only with it, as the Agent SDKs set it.
/// - `DISABLE_AUTOUPDATER=1`: the daemon starts `claude` often and in the
///   background (a usage probe every few minutes, a process per thread),
///   so the updater would check and download again and again, and could
///   swap the binary under a running session. The user's own `claude`,
///   run in a terminal, still updates itself, and the version is checked
///   at every spawn (ADR 0008), so oneiric follows its updates.
const SET_ENV: [(&str, &str); 2] = [
    ("CLAUDE_CODE_SDK_READS_SESSION_STATE", "1"),
    ("DISABLE_AUTOUPDATER", "1"),
];

/// Whether the adapter sets `name`, or takes it away, itself.
pub(crate) fn sets(name: &str) -> bool {
    REMOVED_ENV
        .iter()
        .chain(SET_ENV.iter().map(|(name, _)| name))
        .any(|own| own.eq_ignore_ascii_case(name))
}

/// The environment changes for a `claude` started from a process whose
/// variables are named `inherited`: a value to set, or `None` to remove.
/// Removals come first, so a variable set here is never removed.
pub(crate) fn inherited_env_changes(
    inherited: impl IntoIterator<Item = OsString>,
) -> Vec<(OsString, Option<OsString>)> {
    let mut changes: Vec<(OsString, Option<OsString>)> = inherited
        .into_iter()
        .filter(|key| {
            // Windows variable names ignore case.
            let upper = key.to_string_lossy().to_ascii_uppercase();
            REMOVED_ENV.contains(&upper.as_str())
        })
        .map(|key| (key, None))
        .collect();
    changes.extend(
        SET_ENV
            .iter()
            .map(|(key, value)| (OsString::from(key), Some(OsString::from(value)))),
    );
    changes
}

/// `spawn` with the adapter's environment (the inherited variables of a
/// hosting Claude Code session removed, its own set), then `extra`.
pub(crate) fn with_env(mut spawn: Spawn, extra: &[(OsString, OsString)]) -> Spawn {
    for (key, value) in inherited_env_changes(std::env::vars_os().map(|(key, _)| key)) {
        spawn = match value {
            Some(value) => spawn.env(key, value),
            None => spawn.env_remove(key),
        };
    }
    for (key, value) in extra {
        spawn = spawn.env(key, value);
    }
    spawn
}

/// How to start a session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionOptions {
    /// The working folder: the thread's project root, or the home folder
    /// for a thread in no project (ADR 0008).
    pub cwd: PathBuf,
    /// Flags after the base ones (`--model`, `--resume <id>`, …).
    pub args: Vec<OsString>,
    /// Variables to set, after the adapter's own (so they win).
    pub env: Vec<(OsString, OsString)>,
}

impl SessionOptions {
    /// Every argument: the base flags, then the caller's.
    pub(crate) fn command_line(&self) -> Vec<OsString> {
        BASE_ARGS
            .iter()
            .map(OsString::from)
            .chain(self.args.iter().cloned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(changes: &[(OsString, Option<OsString>)]) -> Vec<(String, Option<String>)> {
        changes
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.as_ref().map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    #[test]
    fn a_hosting_claude_sessions_variables_are_removed_and_the_users_setup_kept() {
        let inherited = [
            "PATH",
            "CLAUDECODE",
            "CLAUDE_CODE_ENTRYPOINT",
            "claude_code_sse_port",
            "CLAUDE_CODE_MESSAGING_TOKEN",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_GIT_BASH_PATH",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "ANTHROPIC_API_KEY",
            "MY_CLAUDE",
        ]
        .map(OsString::from);
        let changes = names(&inherited_env_changes(inherited));
        let none = |k: &str| (k.to_owned(), None);
        let set = |k: &str, v: &str| (k.to_owned(), Some(v.to_owned()));
        assert_eq!(
            changes,
            [
                none("CLAUDECODE"),
                none("CLAUDE_CODE_ENTRYPOINT"),
                none("claude_code_sse_port"),
                none("CLAUDE_CODE_MESSAGING_TOKEN"),
                none("CLAUDE_CODE_SESSION_ID"),
                set("CLAUDE_CODE_SDK_READS_SESSION_STATE", "1"),
                set("DISABLE_AUTOUPDATER", "1"),
            ]
        );
    }

    #[test]
    fn every_variable_a_claude_session_sets_for_its_children_is_removed() {
        // As a Claude Code 2.1.352 session set them for this repository's
        // own development shell.
        let hosted = [
            "CLAUDE_CODE_CHILD_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_PID",
            "CLAUDE_EFFORT",
            "CLAUDE_CODE_MESSAGING_SOCKET",
            "CLAUDECODE",
            "CLAUDE_AGENT_SDK_VERSION",
            "CLAUDE_CODE_CHILD_NOTES_DIR",
            "CLAUDE_CODE_SESSION_ATTENDED",
            "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
            "CLAUDE_CODE_TASK_LIST_ID",
            "CLAUDE_CODE_ENTRYPOINT",
            "CLAUDE_CODE_EXECPATH",
            "CLAUDE_CODE_MESSAGING_TOKEN",
        ];
        let changes = inherited_env_changes(hosted.map(OsString::from));
        let removed: Vec<_> = changes
            .iter()
            .filter(|(_, value)| value.is_none())
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect();
        assert_eq!(removed, hosted);
    }

    #[test]
    fn a_variable_the_adapter_sets_is_not_removed_after() {
        let changes = names(&inherited_env_changes([OsString::from(
            "CLAUDE_CODE_SDK_READS_SESSION_STATE",
        )]));
        assert_eq!(
            changes.last(),
            Some(&("DISABLE_AUTOUPDATER".to_owned(), Some("1".to_owned())))
        );
        let position = |value: Option<&str>| {
            changes
                .iter()
                .position(|(k, v)| {
                    k == "CLAUDE_CODE_SDK_READS_SESSION_STATE" && v.as_deref() == value
                })
                .unwrap()
        };
        assert!(position(None) < position(Some("1")));
    }

    #[test]
    fn the_base_flags_come_before_the_callers() {
        let options = SessionOptions {
            args: vec!["--model".into(), "haiku".into()],
            ..Default::default()
        };
        assert_eq!(
            options.command_line(),
            [
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--model",
                "haiku"
            ]
            .map(OsString::from)
        );
    }
}
