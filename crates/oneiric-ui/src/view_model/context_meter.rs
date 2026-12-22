//! How full a thread's context is: the ring beside the composer's send
//! button (board 7), and what it says under the pointer.

use oneiric_protocol::WireContextUse;

use super::Tone;

/// The share of the context from which the ring warns: Claude summarizes
/// the conversation by itself soon after.
const WARN_FROM: u64 = 80;

#[derive(Debug, Clone, PartialEq)]
pub struct ContextMeter {
    /// The share that is full, from 0 to 1.
    pub share: f32,
    /// Once it is nearly full.
    pub tone: Option<Tone>,
    /// `Context 4% full · 37k of 1M tokens`.
    pub label: String,
}

impl ContextMeter {
    /// The ring for `context`; `None` for a window of nothing.
    pub fn of(context: WireContextUse) -> Option<Self> {
        let percent = context
            .tokens
            .saturating_mul(100)
            .checked_div(context.window)?
            .min(100);
        Some(Self {
            share: percent as f32 / 100.,
            tone: (percent >= WARN_FROM).then_some(Tone::Warning),
            label: format!(
                "Context {percent}% full · {} of {} tokens",
                tokens(context.tokens),
                tokens(context.window)
            ),
        })
    }
}

/// A count of tokens in a few characters: `840`, `37k`, `1.2M`.
fn tokens(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..1_000_000 => format!("{}k", count / 1_000),
        _ => {
            let tenths = count / 100_000;
            match tenths % 10 {
                0 => format!("{}M", tenths / 10),
                tenth => format!("{}.{tenth}M", tenths / 10),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_says_how_full_the_context_is_and_warns_near_the_end() {
        let of = |tokens, window| ContextMeter::of(WireContextUse { tokens, window });
        let meter = of(37_152, 1_000_000).unwrap();
        assert_eq!(meter.label, "Context 3% full · 37k of 1M tokens");
        assert_eq!(meter.tone, None);
        assert_eq!(of(170_000, 200_000).unwrap().tone, Some(Tone::Warning));
        assert_eq!(of(1_250_000, 1_000_000).unwrap().share, 1.);
        assert_eq!(of(1, 0), None);
    }
}
