//! A [`Provider`] that replays a recorded transcript instead of calling an
//! agent. It implements the same trait as real providers, so development and
//! tests exercise the real engine without network access or cost.
//!
//! Transcripts are JSON Lines: one [`ProviderEvent`] per line.

use oneiric_provider::{Capabilities, Provider, ProviderError, ProviderEvent, TurnRequest};
use tokio::sync::mpsc;

pub struct ReplayProvider {
    events: Vec<ProviderEvent>,
}

impl ReplayProvider {
    pub fn from_jsonl(transcript: &str) -> Result<Self, ProviderError> {
        let events = transcript
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
            .map(|(index, line)| {
                serde_json::from_str(line).map_err(|err| ProviderError::Fixture {
                    line: index + 1,
                    message: err.to_string(),
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { events })
    }
}

impl Provider for ReplayProvider {
    fn name(&self) -> &str {
        "replay"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn start_turn(
        &self,
        _request: TurnRequest,
    ) -> Result<mpsc::Receiver<ProviderEvent>, ProviderError> {
        let (tx, rx) = mpsc::channel(64);
        let events = self.events.clone();
        tokio::spawn(async move {
            for event in events {
                if tx.send(event).await.is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRANSCRIPT: &str = r#"
{"type":"text_delta","text":"Hello"}
{"type":"text_delta","text":", world"}
{"type":"turn_completed"}
"#;

    #[tokio::test]
    async fn replays_the_transcript_in_order() {
        let provider = ReplayProvider::from_jsonl(TRANSCRIPT).unwrap();
        let mut rx = provider
            .start_turn(TurnRequest {
                prompt: "hi".into(),
            })
            .unwrap();
        let mut received = Vec::new();
        while let Some(event) = rx.recv().await {
            received.push(event);
        }
        assert_eq!(
            received,
            vec![
                ProviderEvent::TextDelta {
                    text: "Hello".into()
                },
                ProviderEvent::TextDelta {
                    text: ", world".into()
                },
                ProviderEvent::TurnCompleted,
            ]
        );
    }

    #[test]
    fn reports_the_line_of_a_bad_fixture() {
        let err = ReplayProvider::from_jsonl("{\"type\":\"turn_completed\"}\nnot json")
            .err()
            .unwrap();
        assert!(matches!(err, ProviderError::Fixture { line: 2, .. }));
    }
}
