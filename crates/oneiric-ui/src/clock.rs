//! The one place the UI reads the clock and the time zone. The view-model
//! never does: the view hands it the time
//! ([`crate::view_model::WorkspaceModel::set_now`]) and the zone's offset.

/// Now, in milliseconds since the Unix epoch.
pub fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// How far the system's time zone is ahead of UTC at `at_ms` (milliseconds
/// since the Unix epoch), in milliseconds: what the view hands the model
/// ([`crate::view_model::WorkspaceModel::set_utc_offset`]) so it can tell
/// which local day a time falls on. UTC if the zone cannot be read.
pub fn utc_offset_ms(at_ms: u64) -> i64 {
    let Ok(at) = jiff::Timestamp::from_millisecond(i64::try_from(at_ms).unwrap_or(i64::MAX)) else {
        return 0;
    };
    let zone = jiff::tz::TimeZone::try_system().unwrap_or(jiff::tz::TimeZone::UTC);
    i64::from(zone.to_offset(at).seconds()) * 1_000
}
