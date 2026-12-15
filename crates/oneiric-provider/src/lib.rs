//! The seam between the engine and coding agents (Claude, Codex, ACP agents).
//!
//! Every provider maps its own protocol onto [`ProviderEvent`]. Adapters
//! declare only the capabilities the provider really has and never emulate a
//! missing one; the UI reads [`Capabilities`], never provider names.

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

/// What a provider can actually do. Defaults to nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub interrupt: bool,
    pub approvals: bool,
    pub resume: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRequest {
    pub prompt: String,
}

/// Canonical events every adapter emits, in order, ending with
/// [`ProviderEvent::TurnCompleted`] or [`ProviderEvent::Failed`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProviderEvent {
    TextDelta {
        text: String,
    },
    ToolCall {
        name: String,
        input: serde_json::Value,
    },
    TurnCompleted,
    Failed {
        message: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("provider is not available: {0}")]
    Unavailable(String),
    #[error("invalid provider fixture at line {line}: {message}")]
    Fixture { line: usize, message: String },
}

pub trait Provider: Send + Sync {
    fn name(&self) -> &str;

    fn capabilities(&self) -> Capabilities;

    /// Start a turn. Events arrive on the returned channel; it closes when the
    /// turn ends. Must be called from within a tokio runtime.
    fn start_turn(
        &self,
        request: TurnRequest,
    ) -> Result<mpsc::Receiver<ProviderEvent>, ProviderError>;
}
