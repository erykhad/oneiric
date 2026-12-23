//! What the user wrote and has not sent, as the app keeps it over a restart
//! into a new version (ADR 0030): every composer's words, attachments and
//! choices, the commit message, comments on pull requests, and the thread
//! they were at.
//!
//! The version that restores it is newer than the one that kept it, so its
//! parts may only be added to: each has a default for a file without it.

use std::collections::HashMap;

use oneiric_protocol::composer::WireAttachment;
use oneiric_protocol::start::WireIssueRef;
use oneiric_protocol::{ProjectId, ThreadId, WirePermissionMode};
use serde::{Deserialize, Serialize};

use super::pull_request_panel::editing::EditTarget;
use super::terminals::Excerpt;

/// Everything written and not sent, in one window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Unsent {
    /// The thread that was shown; `None`: a new thread was being written.
    pub open: Option<ThreadId>,
    pub draft: UnsentDraft,
    pub messages: Vec<UnsentMessage>,
    pub commit: Option<UnsentCommit>,
    pub comments: Vec<UnsentComment>,
    pub edits: Vec<UnsentEdit>,
}

/// A new thread, as far as it was written.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UnsentDraft {
    pub project_id: Option<ProjectId>,
    pub text: String,
    pub attachments: Vec<WireAttachment>,
    /// What was chosen for it, where that is not the default.
    pub in_terminal: bool,
    pub worktree: Option<bool>,
    pub base: Option<String>,
    pub issue: Option<WireIssueRef>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<WirePermissionMode>,
}

/// A message to a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsentMessage {
    pub thread_id: ThreadId,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<WireAttachment>,
    /// What terminals printed, to go along with it.
    #[serde(default)]
    pub excerpts: Vec<Excerpt>,
}

/// The commit box's message, for a thread's changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsentCommit {
    pub thread_id: ThreadId,
    pub message: String,
}

/// A comment on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsentComment {
    pub thread_id: ThreadId,
    pub number: u64,
    pub text: String,
}

/// Text being written in place in a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsentEdit {
    pub thread_id: ThreadId,
    pub number: u64,
    pub target: EditTarget,
    pub text: String,
    /// What was there when it was begun.
    #[serde(default)]
    pub origin: String,
}

/// What the view's text fields hold.
#[derive(Debug, Clone, Default)]
pub struct Typed {
    pub draft: String,
    pub messages: HashMap<ThreadId, String>,
    pub commit: String,
    /// The pull requests' comment box, and the field for writing in place.
    pub comment: String,
    pub edit: String,
}
