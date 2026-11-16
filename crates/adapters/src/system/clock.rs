//! The system clock and time zone.

use std::time::Duration;

use hotswap_engine::ports::Clock;
use jiff::Timestamp;
use jiff::tz::TimeZone;

/// The longest single sleep. The monotonic clock stops while the machine sleeps, so a long wait wakes now
/// and then to check the wall clock.
const MAX_NAP: Duration = Duration::from_secs(60);

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn time_zone(&self) -> TimeZone {
        TimeZone::system()
    }

    async fn sleep_until(&self, at: Timestamp) {
        // A time in the past doesn't convert, which ends the wait.
        while let Ok(left) = Duration::try_from(Timestamp::now().duration_until(at)) {
            if left.is_zero() {
                break;
            }
            tokio::time::sleep(left.min(MAX_NAP)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;

    #[tokio::test]
    async fn sleeping_until_a_past_time_returns_at_once() {
        let start = std::time::Instant::now();
        SystemClock
            .sleep_until(Timestamp::now() - SignedDuration::from_hours(1))
            .await;
        assert!(start.elapsed() < Duration::from_millis(100));
    }

    #[tokio::test]
    async fn sleeping_until_a_near_time_waits_for_it() {
        let at = Timestamp::now() + SignedDuration::from_millis(50);
        SystemClock.sleep_until(at).await;
        assert!(Timestamp::now() >= at);
    }
}
