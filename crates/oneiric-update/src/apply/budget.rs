//! How long and how much room an update gets: the trial's time to get
//! ready, how long `recover` waits for a trial that may still run, and the
//! free space a snapshot and a restore need. Pure functions of the
//! database's size, so the policy is in one place and tested on its own.

use std::time::Duration;

use oneiric_install::trial;

/// Room a snapshot (and later the restore copy) needs beyond the database's
/// own size, so an update never fills a disk to the last byte.
pub const SPACE_MARGIN: u64 = 64 * 1024 * 1024;

/// How long a trial always has to report ready, whatever the database's
/// size.
pub const READY_TIMEOUT_BASE: Duration = Duration::from_secs(60);

/// How long a trial has to report ready when the request names no limit,
/// for a database of `footprint` bytes (main file and WAL, measured under
/// the database lock before the snapshot): [`READY_TIMEOUT_BASE`] plus one
/// second per MiB. The trial reports ready only after it has replayed the
/// whole event log, which takes longer the larger the log is. One second
/// per MiB is a generous allowance, so a healthy trial is not cut short,
/// while one that hangs is still rolled back in bounded time.
pub fn default_ready_timeout(footprint: u64) -> Duration {
    const MIB: u64 = 1024 * 1024;
    READY_TIMEOUT_BASE.saturating_add(Duration::from_secs(footprint / MIB))
}

/// The least [`default_trial_wait`] gives, however small the database.
pub const RECOVER_MIN_TRIAL_WAIT: Duration = Duration::from_secs(900);

/// What [`default_trial_wait`] adds to a trial's longest life, for its
/// start-up and the gap between the updater's death and `recover`'s
/// measurement.
pub const RECOVER_WAIT_MARGIN: Duration = Duration::from_secs(60);

/// How long `recover` waits by default for a trial still running on a
/// database of `footprint` bytes (main file and WAL, as
/// [`Host::state_footprint`](super::Host::state_footprint) measures them)
/// to give up: as long as a
/// healthy trial can live, which is its wait for the database lock
/// ([`trial::TRIAL_LOCK_PATIENCE`]), the time `apply` gives it
/// to get ready ([`default_ready_timeout`], which grows with the
/// database), and its wait for a commit
/// ([`trial::TRIAL_COMMIT_TIMEOUT`]), plus
/// [`RECOVER_WAIT_MARGIN`]; at least [`RECOVER_MIN_TRIAL_WAIT`]. A trial
/// that hangs longer than that is not healthy: `recover` then refuses
/// (the state is busy) rather than restore under it.
pub fn default_trial_wait(footprint: u64) -> Duration {
    trial::TRIAL_LOCK_PATIENCE
        .saturating_add(default_ready_timeout(footprint))
        .saturating_add(trial::TRIAL_COMMIT_TIMEOUT)
        .saturating_add(RECOVER_WAIT_MARGIN)
        .max(RECOVER_MIN_TRIAL_WAIT)
}

/// Free bytes an update needs for a database of `footprint` bytes: a
/// snapshot in `snapshots\` and, if it rolls back, a staging copy next to
/// the database, each as large as the database, plus [`SPACE_MARGIN`] for
/// the trial's own growth. On one volume both copies count against the
/// same free space; on two, each volume needs room for one copy.
pub fn space_needed(footprint: u64, same_volume: bool) -> u64 {
    let copies = if same_volume { 2 } else { 1 };
    footprint
        .saturating_mul(copies)
        .saturating_add(SPACE_MARGIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_ready_timeout_grows_by_a_second_per_mib() {
        const MIB: u64 = 1024 * 1024;
        assert_eq!(default_ready_timeout(0), Duration::from_secs(60));
        assert_eq!(default_ready_timeout(MIB), Duration::from_secs(61));
        assert_eq!(
            default_ready_timeout(1024 * MIB),
            Duration::from_secs(60 + 1024)
        );
        assert_eq!(
            default_ready_timeout(u64::MAX),
            Duration::from_secs(60 + (u64::MAX / MIB))
        );
    }

    #[test]
    fn the_default_trial_wait_covers_a_trials_whole_life() {
        const MIB: u64 = 1024 * 1024;
        assert_eq!(default_trial_wait(0), RECOVER_MIN_TRIAL_WAIT);
        let large = 2048 * MIB;
        let life = oneiric_install::trial::TRIAL_LOCK_PATIENCE
            + default_ready_timeout(large)
            + oneiric_install::trial::TRIAL_COMMIT_TIMEOUT;
        assert!(
            default_trial_wait(large) > life,
            "{:?}",
            default_trial_wait(large)
        );
        assert!(default_trial_wait(large) > RECOVER_MIN_TRIAL_WAIT);
        assert_eq!(
            default_trial_wait(large),
            Duration::from_secs(15 + 60 + 2048 + 120 + 60)
        );
        assert!(default_trial_wait(u64::MAX) > Duration::from_secs(u64::MAX / MIB));
    }
}
