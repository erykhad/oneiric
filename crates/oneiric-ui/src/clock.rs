//! The one place the UI reads the clock. The view-model never does: the
//! view hands it the time ([`crate::view_model::WorkspaceModel::set_now`]).

/// Now, in milliseconds since the Unix epoch.
pub fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}
