//! How long hotswap remembers short-lived records. Each is dropped when state is saved after it expires.

use jiff::{SignedDuration, Timestamp};

use crate::time::shift;

/// Whom an access token belongs to. Tokens last hours, so a cached answer outlives any token it names.
pub const IDENTITY: SignedDuration = SignedDuration::from_hours(48);

/// A session's failures at a usage limit.
pub const FAILURE: SignedDuration = crate::switching::limit::FAILURE_MEMORY;

/// A usage-limit note that was handled, so it is never handled twice.
pub const HANDLED_NOTE: SignedDuration = SignedDuration::from_hours(24);

/// When a session was last woken, which only matters for the spacing between its wakes.
pub const LAST_WAKE: SignedDuration = crate::switching::wait::WAKE_SPACING;

/// A wake left for a session's next turn end.
pub const LEFT_WAKE: SignedDuration = SignedDuration::from_hours(1);

/// A Codex thread that was continued after a switch.
pub const CONTINUED_THREAD: SignedDuration = SignedDuration::from_hours(24);

/// Whether a record made at `recorded_at` is still kept at `now`.
pub fn is_kept(recorded_at: Timestamp, lifetime: SignedDuration, now: Timestamp) -> bool {
    now < shift(recorded_at, lifetime)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::now;

    #[test]
    fn a_record_is_kept_until_its_lifetime_has_passed() {
        let made = now() - SignedDuration::from_hours(48);
        assert!(is_kept(made, IDENTITY, now() - SignedDuration::from_secs(1)));
        assert!(!is_kept(made, IDENTITY, now()));
    }
}
