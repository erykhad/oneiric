//! Where the engine's time comes from: [`SystemClock`] in the daemon, a fixed
//! clock in tests.

use std::time::{SystemTime, UNIX_EPOCH};

use oneiric_core::Timestamp;

/// Source of time for the engine; tests use a fixed clock.
pub trait Clock: Send + 'static {
    fn now(&self) -> Timestamp;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0);
        Timestamp::from_millis(millis)
    }
}
