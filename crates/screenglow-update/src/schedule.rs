//! When to check for updates: at startup, periodically, and with exponential backoff.

use std::time::Duration;

/// Delay after application start before the first check, so it never competes with startup.
pub const STARTUP_DELAY: Duration = Duration::from_secs(20);
/// Interval between successful checks while running.
pub const INTERVAL: Duration = Duration::from_hours(12);
/// First retry after a failed check.
pub const FIRST_RETRY: Duration = Duration::from_mins(15);

/// Delay before the next check after `failures` consecutive failures (0 after a success).
///
/// Failures back off exponentially from [`FIRST_RETRY`] and never exceed [`INTERVAL`]; a
/// rate-limit reset reported by the provider is honored when it is later.
pub fn next_delay(failures: u32, retry_after: Option<Duration>) -> Duration {
    let backoff = if failures == 0 {
        INTERVAL
    } else {
        FIRST_RETRY
            .saturating_mul(1_u32 << (failures - 1).min(16))
            .min(INTERVAL)
    };
    retry_after.map_or(backoff, |wait| backoff.max(wait))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_up_to_the_interval_and_respects_rate_limits() {
        assert_eq!(next_delay(0, None), INTERVAL);
        assert_eq!(next_delay(1, None), FIRST_RETRY);
        assert_eq!(next_delay(2, None), FIRST_RETRY * 2);
        assert_eq!(next_delay(3, None), FIRST_RETRY * 4);
        assert_eq!(next_delay(40, None), INTERVAL);
        let reset = Duration::from_hours(3);
        assert_eq!(next_delay(1, Some(reset)), reset);
        assert_eq!(next_delay(1, Some(Duration::from_secs(5))), FIRST_RETRY);
    }
}
