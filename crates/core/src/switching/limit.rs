//! The decision when a Claude Code turn hits a usage limit.

use std::fmt;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::model::AccountKey;
use crate::switching::pick::{self, Candidate};
use crate::switching::wait;
use crate::time::shift;
use crate::usage::Usage;

/// How long a session's failures count.
pub(super) const FAILURE_MEMORY: SignedDuration = SignedDuration::from_hours(1);

/// One turn of a session that failed at a usage limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// The account that was active; `None` when it couldn't be identified.
    pub account: Option<AccountKey>,
    pub at: Timestamp,
}

/// What the limit decision looks at.
#[derive(Debug, Clone, Copy)]
pub struct LimitInput<'a> {
    pub auto_swap: bool,
    /// The app's saved logins, in saved order, with live usage.
    pub logins: &'a [Candidate],
    /// The active account; `None` when it can't be identified.
    pub active: Option<&'a AccountKey>,
    /// Whether a switch would keep the active login; one that would lose it never happens.
    pub can_switch: bool,
    /// The early-switch percentage, which account choice ranks by; `None` when the early switch is off.
    pub threshold: Option<u8>,
    pub last_switch: Option<Timestamp>,
    /// This session's failures, including the one being decided.
    pub failures: &'a [Failure],
    pub settle: SignedDuration,
    pub now: Timestamp,
}

/// The decision, with the reason the log gives for it.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitDecision {
    pub outcome: Outcome,
    pub reason: Reason,
}

/// What happens to the account and the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Keep the active account, and wake the session once the settle time after the last switch has
    /// passed.
    Retry,
    /// Keep the active account, and leave the session nothing to do.
    Stay(Done),
    /// Switch, then wake once the settle time has passed.
    Switch { to: AccountKey },
    /// Every account is out: keep the session waiting until `until`, a little after the first account is
    /// back at `first_back`, and decide again.
    Wait { until: Timestamp, first_back: Timestamp },
}

/// Why a limit that keeps the active account leaves the session nothing to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Done {
    AutoSwapOff,
    TooFewAccounts,
    /// The active login can't be identified, so a switch would lose it.
    CannotSwitchSafely,
    /// No other account has room, and none comes back soon enough to wait for.
    NoAccountWithRoom,
}

/// Why the decision was made. Its text completes a log line such as `limit hit on work, staying: …`.
#[derive(Debug, Clone, PartialEq)]
pub enum Reason {
    AutoSwapOff,
    TooFewAccounts,
    ActiveOut(Usage),
    ActiveSignedOut,
    ActiveUnknown,
    /// The switch would lose the active login, which isn't saved.
    SwitchNotSafe,
    EveryAccountOut,
    /// Every account is out, and none is back before the hook times out: the session waits as long as the
    /// hook may run, for a new account, a switch, or a spent reset.
    EveryAccountOutTooLong,
    StillOnPreviousLogin,
    /// The account hit a limit its usage numbers don't show.
    FailedTwice,
    FailedTwiceNoOtherRoom,
    HasRoom,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::AutoSwapOff => f.write_str("auto-swap is off"),
            Reason::TooFewAccounts => f.write_str("fewer than two accounts are saved"),
            Reason::ActiveOut(usage) => write!(f, "the active account is out ({usage})"),
            Reason::ActiveSignedOut => f.write_str("the active account is signed out"),
            Reason::ActiveUnknown => f.write_str("the active account is unknown"),
            Reason::SwitchNotSafe => f.write_str("the login in use isn't saved, so a switch would lose it"),
            Reason::EveryAccountOut => f.write_str("every account is out"),
            Reason::EveryAccountOutTooLong => {
                f.write_str("every account is out, and none is back soon enough to wait for")
            }
            Reason::StillOnPreviousLogin => f.write_str("the session was still on the previous login"),
            Reason::FailedTwice => f.write_str("the session failed twice on an account with room"),
            Reason::FailedTwiceNoOtherRoom => {
                f.write_str("the session failed twice on an account with room, and no other account has room")
            }
            Reason::HasRoom => f.write_str("the active account has room, so the session tries again"),
        }
    }
}

/// Whether the decision needs live usage: auto-swap is on, and there is another account to choose.
pub fn reads_usage(auto_swap: bool, saved_logins: usize) -> bool {
    auto_swap && saved_logins >= 2
}

/// Decides what a usage limit leads to. The first matching case wins, so an active account that is out
/// switches at once, even right after another switch.
pub fn decide(input: &LimitInput<'_>) -> LimitDecision {
    if !input.auto_swap {
        return stay(Done::AutoSwapOff, Reason::AutoSwapOff);
    }
    if input.logins.len() < 2 {
        return stay(Done::TooFewAccounts, Reason::TooFewAccounts);
    }
    let now = input.now;
    let Some(active) = input
        .active
        .and_then(|key| input.logins.iter().find(|login| &login.key == key))
    else {
        return switch_or_wait(input, Reason::ActiveUnknown);
    };
    if active.signed_out.is_some() {
        return switch_or_wait(input, Reason::ActiveSignedOut);
    }
    if let Some(usage) = active.usage.filter(|usage| usage.is_out(now)) {
        return switch_or_wait(input, Reason::ActiveOut(usage));
    }

    let settled_at = input.last_switch.map(|last| shift(last, input.settle));
    if settled_at.is_some_and(|settled| now < settled) {
        return retry(Reason::StillOnPreviousLogin);
    }
    let failures_since_settle = input
        .failures
        .iter()
        .filter(|failure| {
            failure.account.as_ref() == Some(&active.key)
                && settled_at.is_none_or(|settled| failure.at >= settled)
                && now < shift(failure.at, FAILURE_MEMORY)
        })
        .count();
    if failures_since_settle >= 2 {
        return match pick::next(input.logins, Some(&active.key), input.threshold, now)
            .ok()
            .flatten()
        {
            Some(to) => switch(input, to, Reason::FailedTwice),
            None => stay(Done::NoAccountWithRoom, Reason::FailedTwiceNoOtherRoom),
        };
    }
    retry(Reason::HasRoom)
}

fn switch_or_wait(input: &LimitInput<'_>, reason: Reason) -> LimitDecision {
    if let Some(to) = pick::next(input.logins, input.active, input.threshold, input.now)
        .ok()
        .flatten()
    {
        return switch(input, to, reason);
    }
    // A first reset past the hook's timeout still waits as long as the hook may run, so a new account, a
    // switch, or a spent reset in that time wakes the session.
    match pick::first_back(input.logins, input.now) {
        Some((_, first_back)) => LimitDecision {
            outcome: Outcome::Wait {
                until: wait::until(first_back, input.now),
                first_back,
            },
            reason: if wait::back_in_time(first_back, input.now) {
                Reason::EveryAccountOut
            } else {
                Reason::EveryAccountOutTooLong
            },
        },
        None => stay(Done::NoAccountWithRoom, Reason::EveryAccountOutTooLong),
    }
}

fn switch(input: &LimitInput<'_>, to: &Candidate, reason: Reason) -> LimitDecision {
    if input.can_switch {
        LimitDecision {
            outcome: Outcome::Switch { to: to.key.clone() },
            reason,
        }
    } else {
        // Waking would only fail again on the same account.
        stay(Done::CannotSwitchSafely, Reason::SwitchNotSafe)
    }
}

fn retry(reason: Reason) -> LimitDecision {
    LimitDecision {
        outcome: Outcome::Retry,
        reason,
    }
}

fn stay(done: Done, reason: Reason) -> LimitDecision {
    LimitDecision {
        outcome: Outcome::Stay(done),
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{in_minutes, key, login, now, signed_out, unknown, usage, window};

    const SETTLE: SignedDuration = SignedDuration::from_secs(35);

    struct Case {
        auto_swap: bool,
        logins: Vec<Candidate>,
        active: Option<AccountKey>,
        can_switch: bool,
        last_switch: Option<Timestamp>,
        failures: Vec<Failure>,
    }

    impl Case {
        fn new(logins: Vec<Candidate>) -> Self {
            Self {
                auto_swap: true,
                logins,
                active: Some(key("a")),
                can_switch: true,
                last_switch: None,
                failures: vec![failure("a", 0)],
            }
        }

        fn decide(&self) -> LimitDecision {
            decide(&LimitInput {
                auto_swap: self.auto_swap,
                logins: &self.logins,
                active: self.active.as_ref(),
                can_switch: self.can_switch,
                threshold: Some(90),
                last_switch: self.last_switch,
                failures: &self.failures,
                settle: SETTLE,
                now: now(),
            })
        }
    }

    fn failure(account: &str, seconds_ago: i64) -> Failure {
        Failure {
            account: Some(key(account)),
            at: now() - SignedDuration::from_secs(seconds_ago),
        }
    }

    fn seconds_ago(seconds: i64) -> Timestamp {
        now() - SignedDuration::from_secs(seconds)
    }

    fn switch_to(name: &str) -> Outcome {
        Outcome::Switch { to: key(name) }
    }

    #[test]
    fn usage_is_read_only_with_auto_swap_on_and_two_logins() {
        assert!(reads_usage(true, 2));
        assert!(!reads_usage(true, 1));
        assert!(!reads_usage(false, 3));
    }

    #[test]
    fn with_auto_swap_off_the_session_stays_without_a_wake() {
        let mut case = Case::new(vec![login("a", 100.0, 0.0), login("b", 0.0, 0.0)]);
        case.auto_swap = false;
        assert_eq!(case.decide(), stay(Done::AutoSwapOff, Reason::AutoSwapOff));
    }

    #[test]
    fn with_one_saved_login_the_session_stays_without_a_wake() {
        let case = Case::new(vec![login("a", 100.0, 0.0)]);
        assert_eq!(case.decide(), stay(Done::TooFewAccounts, Reason::TooFewAccounts));
    }

    #[test]
    fn a_limits_switch_ranks_by_the_early_switch_percentage_and_spares_the_other_claude_app() {
        let spared = |percent: f64| Candidate {
            other_app: true,
            ..login("b", percent, 0.0)
        };
        let case = Case::new(vec![login("a", 100.0, 0.0), spared(10.0), login("c", 25.0, 0.0)]);
        assert_eq!(case.decide().outcome, switch_to("c"));
        // Counted 20 points fuller, the other app's account is still below the percentage, unlike `c`.
        let below = Case::new(vec![login("a", 100.0, 0.0), spared(75.0), login("c", 94.0, 0.0)]);
        assert_eq!(below.decide().outcome, switch_to("b"));
    }

    #[test]
    fn an_out_active_account_switches_to_the_chosen_account() {
        let case = Case::new(vec![
            login("a", 100.0, 20.0),
            login("b", 50.0, 0.0),
            login("c", 10.0, 0.0),
        ]);
        let decision = case.decide();
        assert_eq!(decision.outcome, switch_to("c"));
        assert_eq!(
            decision.reason.to_string(),
            "the active account is out (5h 100%, 7d 20%)"
        );
    }

    #[test]
    fn an_out_active_account_switches_even_right_after_another_switch() {
        let mut case = Case::new(vec![login("a", 100.0, 0.0), login("b", 0.0, 0.0)]);
        case.last_switch = Some(seconds_ago(5));
        assert_eq!(case.decide().outcome, switch_to("b"));
    }

    #[test]
    fn an_unidentified_active_account_switches() {
        let mut case = Case::new(vec![login("a", 0.0, 0.0), login("b", 50.0, 0.0)]);
        case.active = None;
        let decision = case.decide();
        assert_eq!(decision.outcome, switch_to("a"));
        assert_eq!(decision.reason, Reason::ActiveUnknown);
    }

    #[test]
    fn a_signed_out_active_account_switches() {
        let case = Case::new(vec![signed_out(unknown("a")), login("b", 50.0, 0.0)]);
        let decision = case.decide();
        assert_eq!(decision.outcome, switch_to("b"));
        assert_eq!(decision.reason, Reason::ActiveSignedOut);
    }

    #[test]
    fn a_switch_that_would_lose_the_active_login_is_a_stay_without_a_wake() {
        let mut case = Case::new(vec![login("a", 100.0, 0.0), login("b", 0.0, 0.0)]);
        case.can_switch = false;
        assert_eq!(case.decide(), stay(Done::CannotSwitchSafely, Reason::SwitchNotSafe));
    }

    #[test]
    fn when_every_account_is_out_the_hook_waits_until_the_first_is_back() {
        let mut b = login("b", 100.0, 0.0);
        b.usage = Some(Usage {
            five_hour: Some(window(100.0, 45)),
            weekly: None,
        });
        let case = Case::new(vec![login("a", 100.0, 0.0), b]);
        let decision = case.decide();
        assert_eq!(
            decision.outcome,
            Outcome::Wait {
                until: in_minutes(46),
                first_back: in_minutes(45)
            }
        );
        assert_eq!(decision.reason, Reason::EveryAccountOut);
    }

    #[test]
    fn when_every_account_is_out_past_the_hook_timeout_the_session_waits_as_long_as_the_hook_may_run() {
        let mut far = login("a", 100.0, 0.0);
        far.usage = Some(Usage {
            five_hour: None,
            weekly: Some(window(100.0, 3 * 24 * 60)),
        });
        let mut other = far.clone();
        other.key = key("b");
        let case = Case::new(vec![far, other]);
        let decision = case.decide();
        assert_eq!(
            decision.outcome,
            Outcome::Wait {
                until: in_minutes(6 * 60 - 5),
                first_back: in_minutes(3 * 24 * 60)
            }
        );
        assert_eq!(decision.reason, Reason::EveryAccountOutTooLong);
    }

    #[test]
    fn within_the_settle_time_the_session_was_still_on_the_previous_login() {
        let mut case = Case::new(vec![login("a", 20.0, 0.0), login("b", 0.0, 0.0)]);
        case.last_switch = Some(seconds_ago(20));
        let decision = case.decide();
        assert_eq!(decision, retry(Reason::StillOnPreviousLogin));
        assert_eq!(
            decision.reason.to_string(),
            "the session was still on the previous login"
        );
    }

    #[test]
    fn a_first_failure_on_an_account_with_room_tries_again_at_once() {
        let mut case = Case::new(vec![login("a", 20.0, 0.0), login("b", 0.0, 0.0)]);
        case.last_switch = Some(seconds_ago(60));
        assert_eq!(case.decide(), retry(Reason::HasRoom));
    }

    #[test]
    fn unknown_usage_on_the_active_account_counts_as_room() {
        let case = Case::new(vec![unknown("a"), login("b", 0.0, 0.0)]);
        assert_eq!(case.decide(), retry(Reason::HasRoom));
    }

    #[test]
    fn a_second_failure_after_the_settle_time_switches() {
        let mut case = Case::new(vec![login("a", 20.0, 0.0), login("b", 0.0, 0.0)]);
        case.last_switch = Some(seconds_ago(120));
        case.failures = vec![failure("a", 60), failure("a", 0)];
        let decision = case.decide();
        assert_eq!(decision.outcome, switch_to("b"));
        assert_eq!(decision.reason, Reason::FailedTwice);
    }

    #[test]
    fn failures_before_the_settle_time_ended_do_not_count() {
        let mut case = Case::new(vec![login("a", 20.0, 0.0), login("b", 0.0, 0.0)]);
        case.last_switch = Some(seconds_ago(60));
        case.failures = vec![failure("a", 50), failure("a", 0)];
        assert_eq!(case.decide(), retry(Reason::HasRoom));
    }

    #[test]
    fn failures_on_another_account_do_not_count() {
        let mut case = Case::new(vec![login("a", 20.0, 0.0), login("b", 0.0, 0.0)]);
        case.failures = vec![failure("b", 60), failure("a", 0)];
        assert_eq!(case.decide(), retry(Reason::HasRoom));
    }

    #[test]
    fn failures_older_than_an_hour_do_not_count() {
        let mut case = Case::new(vec![login("a", 20.0, 0.0), login("b", 0.0, 0.0)]);
        case.failures = vec![failure("a", 3600), failure("a", 0)];
        assert_eq!(case.decide(), retry(Reason::HasRoom));
    }

    #[test]
    fn a_second_failure_with_no_other_account_with_room_stays_without_a_wake() {
        let mut case = Case::new(vec![login("a", 20.0, 0.0), login("b", 100.0, 0.0)]);
        case.failures = vec![failure("a", 60), failure("a", 0)];
        assert_eq!(
            case.decide(),
            stay(Done::NoAccountWithRoom, Reason::FailedTwiceNoOtherRoom)
        );
    }

    #[test]
    fn the_log_reason_names_the_usage_that_made_the_account_out() {
        let reason = Reason::ActiveOut(usage(3.0, 100.0));
        assert_eq!(reason.to_string(), "the active account is out (5h 3%, 7d 100%)");
    }
}
