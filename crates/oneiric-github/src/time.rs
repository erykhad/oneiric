//! GitHub's timestamps (RFC 3339, `2026-12-20T00:28:16Z`) as the
//! milliseconds since the Unix epoch the protocol carries.

/// `text` as milliseconds since the Unix epoch; `None` if it is not a
/// timestamp, or before the epoch.
pub(crate) fn timestamp_ms(text: &str) -> Option<u64> {
    let timestamp: jiff::Timestamp = text.parse().ok()?;
    u64::try_from(timestamp.as_millisecond()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn githubs_timestamps_become_milliseconds() {
        assert_eq!(timestamp_ms("1970-01-01T00:00:01Z"), Some(1_000));
        assert_eq!(
            timestamp_ms("2026-12-20T00:28:16Z"),
            Some(1_797_726_496_000)
        );
        assert_eq!(timestamp_ms("yesterday"), None);
        assert_eq!(timestamp_ms("1969-12-31T23:59:59Z"), None);
    }
}
