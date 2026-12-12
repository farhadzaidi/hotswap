//! When a usage reading can be reused, and what stands in for one the service won't give.
//!
//! The usage endpoint rate-limits each login after a few calls in a row, and many sessions can hit a
//! limit within the same minute, so hotswap remembers each login's last reading and its rate limit.

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::time::shift;
use crate::usage::resets::Resets;
use crate::usage::{FableAllowance, Usage, UsageRead};

/// A reading younger than this is reused instead of asking again.
const REUSE_WITHIN: SignedDuration = SignedDuration::from_secs(20);

/// While the service won't answer, a reading younger than this stands in for a new one.
const STAND_IN_WITHIN: SignedDuration = SignedDuration::from_mins(10);

/// What hotswap remembers about one app login's usage.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageCache {
    #[serde(skip_serializing_if = "Option::is_none")]
    last: Option<Reading>,
    /// No call goes out for this login until then.
    #[serde(skip_serializing_if = "Option::is_none")]
    rate_limited_until: Option<Timestamp>,
}

/// A reading and when the service gave it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub usage: Usage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fable: Option<FableAllowance>,
    /// The plan's id as the service gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// The banked resets the service listed with the windows; `None` when they couldn't be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets: Option<Resets>,
    /// How many resets the account holds when only that count could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlisted_resets: Option<u32>,
    pub at: Timestamp,
}

/// What a usage read gave the caller. Each reading keeps the time the service gave it, so a reused or
/// standing-in reading can say how old it is.
#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    /// A live reading from the service.
    Fresh(Reading),
    /// A recent reading, reused instead of asking again.
    Reused(Reading),
    /// The last reading, standing in while the service can't give one.
    StandIn(Reading),
    Unknown,
    /// The service refused the login.
    Rejected,
}

impl Read {
    /// The reading, whatever its source; `None` when the usage is unknown.
    pub fn reading(&self) -> Option<&Reading> {
        match self {
            Read::Fresh(reading) | Read::Reused(reading) | Read::StandIn(reading) => Some(reading),
            Read::Unknown | Read::Rejected => None,
        }
    }

    /// The usage to decide by; `None` when it is unknown.
    pub fn usage(&self) -> Option<Usage> {
        self.reading().map(|reading| reading.usage)
    }
}

impl UsageCache {
    /// The answer without a call, or `None` when a call is needed. A rate-limited login is never asked;
    /// a recent reading is reused unless the caller needs a fresh one.
    pub fn lookup(&self, fresh: bool, now: Timestamp) -> Option<Read> {
        if self.rate_limited_until.is_some_and(|until| now < until) {
            return Some(self.stand_in(now));
        }
        self.last
            .as_ref()
            .filter(|last| !fresh && now < shift(last.at, REUSE_WITHIN))
            .map(|last| Read::Reused(last.clone()))
    }

    /// Remembers what a call gave and says what the caller gets.
    pub fn record(&mut self, read: UsageRead, now: Timestamp) -> Read {
        match read {
            UsageRead::Limits(report) => {
                let reading = Reading {
                    usage: report.usage,
                    fable: report.fable,
                    plan: report.plan,
                    resets: report.resets,
                    unlisted_resets: report.unlisted_resets,
                    at: now,
                };
                self.last = Some(reading.clone());
                self.rate_limited_until = None;
                Read::Fresh(reading)
            }
            UsageRead::RateLimitedUntil(until) => {
                self.rate_limited_until = Some(until);
                self.stand_in(now)
            }
            UsageRead::Rejected => Read::Rejected,
            UsageRead::Unknown => self.stand_in(now),
        }
    }

    /// The last reading if it is recent enough to stand in for a new one.
    pub fn stand_in(&self, now: Timestamp) -> Read {
        self.last
            .as_ref()
            .filter(|last| now < shift(last.at, STAND_IN_WITHIN))
            .map_or(Read::Unknown, |last| Read::StandIn(last.clone()))
    }

    /// Forgets the reading, so the next read asks the service, and keeps any rate limit. A spent reset
    /// changed the usage the reading shows.
    pub fn forget_reading(&mut self) {
        self.last = None;
    }

    /// The last reading's usage, however old: for what doesn't age with it, such as when a full window resets.
    pub fn last_usage(&self) -> Option<Usage> {
        self.last.as_ref().map(|reading| reading.usage)
    }

    /// What hotswap knows without a call: a recent reading, else the last one while it may stand in.
    pub fn without_call(&self, now: Timestamp) -> Read {
        self.lookup(false, now).unwrap_or_else(|| self.stand_in(now))
    }

    /// Until when the service asked hotswap not to call for this login, while that is still ahead.
    pub fn rate_limited_until(&self, now: Timestamp) -> Option<Timestamp> {
        self.rate_limited_until.filter(|&until| now < until)
    }

    /// Whether the last reading, however old, has the account out at `now`. Usage only falls when a window
    /// resets, so a reading that says out holds until then.
    pub fn is_out(&self, now: Timestamp) -> bool {
        self.last.as_ref().is_some_and(|last| last.usage.is_out(now))
    }

    /// The next moment after `now` at which what this cache says without a call changes by time alone: its
    /// reading stops being reused or standing in, its rate limit ends, a window of its reading or Fable's
    /// allowance resets, or a banked reset starts or ends.
    pub fn next_change(&self, now: Timestamp) -> Option<Timestamp> {
        let reading = self.last.iter().flat_map(|last| {
            let windows = last
                .usage
                .windows()
                .map(|(_, window)| window)
                .chain(last.fable.map(|fable| fable.window))
                .filter_map(|window| window.resets_at);
            let banked = last.resets.iter().flat_map(Resets::changes);
            [shift(last.at, REUSE_WITHIN), shift(last.at, STAND_IN_WITHIN)]
                .into_iter()
                .chain(windows)
                .chain(banked)
        });
        reading.chain(self.rate_limited_until).filter(|&at| now < at).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{ending_in, grant, now, usage, window};
    use crate::usage::UsageReport;

    fn secs(seconds: i64) -> SignedDuration {
        SignedDuration::from_secs(seconds)
    }

    /// The reading a cache holds when it was taken `seconds_ago`.
    fn taken(seconds_ago: i64) -> Reading {
        Reading {
            usage: usage(10.0, 20.0),
            fable: None,
            plan: None,
            resets: None,
            unlisted_resets: None,
            at: now() - secs(seconds_ago),
        }
    }

    fn limits(usage: Usage) -> UsageRead {
        UsageRead::Limits(UsageReport {
            usage,
            ..UsageReport::default()
        })
    }

    fn read_at(seconds_ago: i64) -> UsageCache {
        UsageCache {
            last: Some(taken(seconds_ago)),
            rate_limited_until: None,
        }
    }

    #[test]
    fn a_reading_under_20_seconds_old_is_reused_with_the_time_it_was_taken() {
        assert_eq!(read_at(19).lookup(false, now()), Some(Read::Reused(taken(19))));
    }

    #[test]
    fn a_reading_20_seconds_old_needs_a_call() {
        assert_eq!(read_at(20).lookup(false, now()), None);
    }

    #[test]
    fn a_caller_that_needs_a_fresh_reading_always_calls() {
        assert_eq!(read_at(1).lookup(true, now()), None);
    }

    #[test]
    fn nothing_saved_needs_a_call() {
        assert_eq!(UsageCache::default().lookup(false, now()), None);
    }

    #[test]
    fn a_rate_limited_login_is_not_asked_even_for_a_fresh_reading() {
        let mut cache = read_at(60);
        cache.rate_limited_until = Some(now() + secs(1));
        assert_eq!(cache.lookup(true, now()), Some(Read::StandIn(taken(60))));
    }

    #[test]
    fn a_rate_limited_login_with_an_old_reading_reads_as_unknown() {
        let mut cache = read_at(10 * 60);
        cache.rate_limited_until = Some(now() + secs(1));
        assert_eq!(cache.lookup(false, now()), Some(Read::Unknown));
    }

    #[test]
    fn once_the_rate_limit_passes_a_call_goes_out() {
        let mut cache = read_at(60);
        cache.rate_limited_until = Some(now());
        assert_eq!(cache.lookup(false, now()), None);
    }

    #[test]
    fn a_live_reading_is_remembered_and_ends_a_rate_limit() {
        let mut cache = read_at(60);
        cache.rate_limited_until = Some(now() - secs(1));
        let fresh = Reading {
            usage: usage(50.0, 60.0),
            fable: None,
            plan: None,
            resets: None,
            unlisted_resets: None,
            at: now(),
        };
        assert_eq!(
            cache.record(limits(usage(50.0, 60.0)), now()),
            Read::Fresh(fresh.clone())
        );
        assert_eq!(cache.last, Some(fresh));
        assert_eq!(cache.rate_limited_until, None);
    }

    #[test]
    fn a_rate_limit_is_remembered_and_the_last_reading_stands_in_with_its_own_time() {
        let mut cache = read_at(9 * 60);
        let until = now() + secs(300);
        assert_eq!(
            cache.record(UsageRead::RateLimitedUntil(until), now()),
            Read::StandIn(taken(9 * 60))
        );
        assert_eq!(cache.rate_limited_until, Some(until));
    }

    #[test]
    fn a_failed_read_falls_back_to_a_reading_under_10_minutes_old() {
        assert_eq!(
            read_at(599).record(UsageRead::Unknown, now()),
            Read::StandIn(taken(599))
        );
        assert_eq!(read_at(600).record(UsageRead::Unknown, now()), Read::Unknown);
    }

    #[test]
    fn a_rejection_is_passed_on_and_keeps_the_last_reading() {
        let mut cache = read_at(5);
        assert_eq!(cache.record(UsageRead::Rejected, now()), Read::Rejected);
        assert!(cache.last.is_some());
    }

    #[test]
    fn without_a_call_a_recent_reading_is_reused_and_an_older_one_stands_in() {
        assert_eq!(read_at(5).without_call(now()), Read::Reused(taken(5)));
        assert_eq!(read_at(60).without_call(now()), Read::StandIn(taken(60)));
        assert_eq!(read_at(600).without_call(now()), Read::Unknown);
        assert_eq!(UsageCache::default().without_call(now()), Read::Unknown);
    }

    #[test]
    fn a_rate_limit_counts_only_until_it_passes() {
        let mut cache = read_at(60);
        cache.rate_limited_until = Some(now() + secs(30));
        assert_eq!(cache.rate_limited_until(now()), Some(now() + secs(30)));
        assert_eq!(cache.rate_limited_until(now() + secs(30)), None);
    }

    #[test]
    fn a_reading_that_says_out_holds_until_its_window_resets_however_old_it_is() {
        // The 5-hour window of `usage` resets an hour from now; the reading is from an hour ago.
        let mut cache = UsageCache::default();
        cache.record(limits(usage(100.0, 20.0)), now() - secs(3600));
        assert_eq!(cache.without_call(now()), Read::Unknown);
        assert!(cache.is_out(now()));
        assert!(!cache.is_out(now() + secs(3600)));
        assert!(!read_at(5).is_out(now()));
        assert!(!UsageCache::default().is_out(now()));
    }

    #[test]
    fn what_a_cache_says_next_changes_when_its_reading_ages_or_a_window_resets() {
        let cache = read_at(5);
        assert_eq!(cache.next_change(now()), Some(now() + secs(15)), "no longer reused");
        assert_eq!(
            cache.next_change(now() + secs(15)),
            Some(now() + secs(595)),
            "no longer standing in"
        );
        // The windows of `usage` reset in an hour and in three days, counted from now.
        assert_eq!(cache.next_change(now() + secs(595)), Some(now() + secs(3600)));
        assert_eq!(cache.next_change(now() + secs(3 * 24 * 3600)), None);
        assert_eq!(UsageCache::default().next_change(now()), None);
    }

    #[test]
    fn a_rate_limit_ending_changes_what_a_cache_says() {
        let cache = UsageCache {
            last: None,
            rate_limited_until: Some(now() + secs(30)),
        };
        assert_eq!(cache.next_change(now()), Some(now() + secs(30)));
        assert_eq!(cache.next_change(now() + secs(30)), None);
    }

    #[test]
    fn a_banked_reset_starting_or_ending_changes_what_a_cache_says() {
        let mut cache = UsageCache::default();
        let report = UsageReport {
            resets: Some(Resets {
                grants: vec![ending_in(grant("g", "full", 1), 30)],
                usable_count: None,
            }),
            ..UsageReport::default()
        };
        cache.record(UsageRead::Limits(report), now());
        // Past the reading's ten minutes as a stand-in, only the grant's end is left.
        assert_eq!(cache.next_change(now() + secs(11 * 60)), Some(now() + secs(30 * 60)));
    }

    #[test]
    fn fables_allowance_is_kept_with_its_reading_and_its_reset_changes_what_a_cache_says() {
        let fable = FableAllowance {
            window: window(19.0, 45),
            share_of_weekly: Some(50.0),
        };
        let mut cache = UsageCache::default();
        let report = UsageReport {
            fable: Some(fable),
            ..UsageReport::default()
        };
        cache.record(UsageRead::Limits(report), now());
        assert_eq!(
            cache.without_call(now()).reading().and_then(|reading| reading.fable),
            Some(fable)
        );
        assert_eq!(cache.next_change(now() + secs(11 * 60)), Some(now() + secs(45 * 60)));
    }

    #[test]
    fn forgetting_the_reading_keeps_the_rate_limit() {
        let mut cache = read_at(5);
        cache.rate_limited_until = Some(now() + secs(30));
        cache.forget_reading();
        assert_eq!(cache.lookup(false, now()), Some(Read::Unknown));
        assert_eq!(cache.rate_limited_until(now()), Some(now() + secs(30)));
        let mut unlimited = read_at(5);
        unlimited.forget_reading();
        assert_eq!(unlimited.lookup(false, now()), None);
    }

    #[test]
    fn only_readings_carry_usage_and_a_time() {
        assert_eq!(Read::StandIn(taken(30)).usage(), Some(usage(10.0, 20.0)));
        assert_eq!(
            Read::Reused(taken(5)).reading().map(|reading| reading.at),
            Some(now() - secs(5))
        );
        assert_eq!(Read::Unknown.reading(), None);
        assert_eq!(Read::Rejected.usage(), None);
    }
}
