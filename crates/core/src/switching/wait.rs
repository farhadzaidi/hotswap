//! Waiting for an account to come back, and when a wake may go out.

use jiff::{SignedDuration, Timestamp};

use crate::model::AccountKey;
use crate::switching::pick::{self, Candidate};
use crate::time::shift;

/// How long Claude Code lets a hotswap hook run.
const HOOK_TIMEOUT: SignedDuration = SignedDuration::from_hours(6);

/// A wait must end at least this long before the hook times out.
const HOOK_TIMEOUT_MARGIN: SignedDuration = SignedDuration::from_mins(5);

/// A wait lasts this long past the first reset, so the service has surely reset the window.
const AFTER_RESET: SignedDuration = SignedDuration::from_mins(1);

/// The least time between two wakes of the same session.
pub(super) const WAKE_SPACING: SignedDuration = SignedDuration::from_secs(30);

/// Until when a hook waits for the first account back, or `None` when that is too late for the hook.
/// A later reset is left to Claude Code's own automatic continue.
pub(super) fn until(first_back: Timestamp, now: Timestamp) -> Option<Timestamp> {
    let until = shift(first_back, AFTER_RESET);
    let latest = shift(now, HOOK_TIMEOUT - HOOK_TIMEOUT_MARGIN);
    (until <= latest).then_some(until)
}

/// The account that hit the limit a wait is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitHit {
    /// `None` when the active account couldn't be identified.
    pub account: Option<AccountKey>,
    /// When its full windows reset, from the reading the wait started with.
    pub back_at: Option<Timestamp>,
}

/// What a wait's end looks at, with usage read again.
#[derive(Debug, Clone, Copy)]
pub struct WaitEndInput<'a> {
    pub auto_swap: bool,
    /// The app's saved logins, in saved order.
    pub logins: &'a [Candidate],
    /// The active account; `None` when it can't be identified.
    pub active: Option<&'a AccountKey>,
    pub hit: &'a LimitHit,
    /// Whether a switch would keep the active login; one that would lose it never happens.
    pub can_switch: bool,
    pub now: Timestamp,
}

/// What to do when a wait ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitEnd {
    /// Auto-swap was turned off meanwhile.
    AutoSwapOff,
    /// The active account has room.
    Wake,
    /// The active account's usage can't be read, but it is still the one that hit the limit and its
    /// reset time has passed. A long wait can leave its access token expired.
    WakeAfterReset,
    /// Switch to this account, then wake.
    Switch { to: AccountKey },
    /// No account is back.
    NothingBack,
}

/// What to do when a wait ends. Several sessions can wait at once: the first switches, and the rest find
/// that the active account has room.
pub fn end(input: &WaitEndInput<'_>) -> WaitEnd {
    if !input.auto_swap {
        return WaitEnd::AutoSwapOff;
    }
    let now = input.now;
    let active = input
        .active
        .and_then(|key| input.logins.iter().find(|login| &login.key == key));
    if let Some(active) = active.filter(|active| !active.signed_out) {
        match active.usage {
            Some(usage) if !usage.is_out(now) => return WaitEnd::Wake,
            None if input.hit.account.as_ref() == Some(&active.key)
                && input.hit.back_at.is_some_and(|back| back <= now) =>
            {
                return WaitEnd::WakeAfterReset;
            }
            _ => {}
        }
    }
    match pick::next(input.logins, input.active, now).ok().flatten() {
        Some(to) if input.can_switch && to.usage.is_some() => WaitEnd::Switch { to: to.key.clone() },
        _ => WaitEnd::NothingBack,
    }
}

/// When a wake may go out: once the settle time after the last switch has passed, so the session
/// continues on the new login.
pub fn wake_at(last_switch: Option<Timestamp>, settle: SignedDuration, now: Timestamp) -> Timestamp {
    last_switch.map_or(now, |last| now.max(shift(last, settle)))
}

/// Whether a session may be woken at `at`, given when it was last woken. The failures of a burst all
/// ask to wake at the same moment; this lets only the first through.
pub fn may_wake(last_wake: Option<Timestamp>, at: Timestamp) -> bool {
    last_wake.is_none_or(|last| at >= shift(last, WAKE_SPACING))
}

/// Whether a wake left for a session goes out at its turn end: only while auto-swap is on and the active
/// account has room, since otherwise the session would stop at the limit again. `active` is `None` when
/// the active account can't be identified.
pub fn delivers_left_wake(auto_swap: bool, active: Option<&Candidate>, now: Timestamp) -> bool {
    auto_swap && active.is_some_and(|active| active.has_room(now))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{in_minutes, key, login, now, signed_out, unknown};

    #[test]
    fn a_wait_lasts_until_a_minute_after_the_first_account_is_back() {
        assert_eq!(until(in_minutes(30), now()), Some(in_minutes(31)));
    }

    #[test]
    fn a_wait_that_would_reach_the_hook_timeout_does_not_start() {
        let last_ok = in_minutes(6 * 60 - 5 - 1);
        assert_eq!(until(last_ok, now()), Some(in_minutes(6 * 60 - 5)));
        assert_eq!(until(in_minutes(6 * 60 - 5), now()), None);
    }

    fn hit(name: &str, back_in_minutes: i64) -> LimitHit {
        LimitHit {
            account: Some(key(name)),
            back_at: Some(in_minutes(back_in_minutes)),
        }
    }

    fn end_with(logins: &[Candidate], active: &str, hit: &LimitHit) -> WaitEnd {
        let active = key(active);
        end(&WaitEndInput {
            auto_swap: true,
            logins,
            active: Some(&active),
            hit,
            can_switch: true,
            now: now(),
        })
    }

    #[test]
    fn a_wait_does_nothing_when_auto_swap_was_turned_off() {
        let logins = [login("a", 0.0, 0.0), login("b", 0.0, 0.0)];
        let active = key("a");
        let hit = hit("a", -1);
        let input = WaitEndInput {
            auto_swap: false,
            logins: &logins,
            active: Some(&active),
            hit: &hit,
            can_switch: true,
            now: now(),
        };
        assert_eq!(end(&input), WaitEnd::AutoSwapOff);
    }

    #[test]
    fn a_wait_wakes_when_the_active_account_has_room() {
        let logins = [login("a", 0.0, 0.0), login("b", 0.0, 0.0)];
        assert_eq!(end_with(&logins, "a", &hit("a", -1)), WaitEnd::Wake);
    }

    #[test]
    fn a_wait_switches_to_a_known_account_with_room() {
        let logins = [login("a", 100.0, 0.0), login("b", 40.0, 0.0)];
        assert_eq!(end_with(&logins, "a", &hit("a", 30)), WaitEnd::Switch { to: key("b") });
    }

    #[test]
    fn a_wait_does_not_switch_to_an_account_with_unknown_usage() {
        let logins = [login("a", 100.0, 0.0), unknown("b")];
        assert_eq!(end_with(&logins, "a", &hit("a", 30)), WaitEnd::NothingBack);
    }

    #[test]
    fn a_wait_does_not_switch_when_the_switch_would_lose_the_active_login() {
        let logins = [login("a", 100.0, 0.0), login("b", 40.0, 0.0)];
        let active = key("a");
        let hit = hit("a", 30);
        let input = WaitEndInput {
            auto_swap: true,
            logins: &logins,
            active: Some(&active),
            hit: &hit,
            can_switch: false,
            now: now(),
        };
        assert_eq!(end(&input), WaitEnd::NothingBack);
    }

    #[test]
    fn an_unreadable_active_account_wakes_once_its_own_reset_passed() {
        let logins = [unknown("a"), login("b", 100.0, 0.0)];
        assert_eq!(end_with(&logins, "a", &hit("a", -1)), WaitEnd::WakeAfterReset);
    }

    #[test]
    fn an_unreadable_active_account_does_not_wake_before_its_reset() {
        let logins = [unknown("a"), login("b", 100.0, 0.0)];
        assert_eq!(end_with(&logins, "a", &hit("a", 10)), WaitEnd::NothingBack);
    }

    #[test]
    fn an_unreadable_active_account_that_did_not_hit_the_limit_does_not_wake() {
        let logins = [unknown("a"), login("b", 100.0, 0.0)];
        assert_eq!(end_with(&logins, "a", &hit("b", -1)), WaitEnd::NothingBack);
    }

    #[test]
    fn a_rejected_active_login_is_not_woken() {
        let logins = [signed_out(unknown("a")), login("b", 100.0, 0.0)];
        assert_eq!(end_with(&logins, "a", &hit("a", -1)), WaitEnd::NothingBack);
    }

    #[test]
    fn an_unidentified_active_account_does_not_wake_after_a_reset() {
        let logins = [unknown("a"), login("b", 100.0, 0.0)];
        let hit = LimitHit {
            account: None,
            back_at: Some(in_minutes(-1)),
        };
        assert_eq!(end_with(&logins, "a", &hit), WaitEnd::NothingBack);
    }

    #[test]
    fn a_left_wake_goes_out_only_with_auto_swap_on_and_room_on_the_active_account() {
        let room = login("a", 50.0, 0.0);
        let out = login("a", 100.0, 0.0);
        assert!(delivers_left_wake(true, Some(&room), now()));
        assert!(delivers_left_wake(true, Some(&unknown("a")), now()));
        assert!(!delivers_left_wake(false, Some(&room), now()));
        assert!(!delivers_left_wake(true, Some(&out), now()));
        assert!(!delivers_left_wake(true, Some(&signed_out(unknown("a"))), now()));
        assert!(!delivers_left_wake(true, None, now()));
    }

    #[test]
    fn a_wake_waits_for_the_settle_time_after_the_last_switch() {
        let settle = SignedDuration::from_secs(35);
        let switched = now() - SignedDuration::from_secs(10);
        assert_eq!(
            wake_at(Some(switched), settle, now()),
            now() + SignedDuration::from_secs(25)
        );
        assert_eq!(wake_at(Some(in_minutes(-5)), settle, now()), now());
        assert_eq!(wake_at(None, settle, now()), now());
    }

    #[test]
    fn a_session_is_woken_at_most_once_every_thirty_seconds() {
        let last = now() - SignedDuration::from_secs(29);
        assert!(!may_wake(Some(last), now()));
        assert!(may_wake(Some(now() - WAKE_SPACING), now()));
        assert!(may_wake(None, now()));
    }

    #[test]
    fn only_the_first_wake_of_a_burst_goes_out() {
        let moment = now();
        let mut last_wake = None;
        let delivered = (0..4)
            .filter(|_| {
                let ok = may_wake(last_wake, moment);
                if ok {
                    last_wake = Some(moment);
                }
                ok
            })
            .count();
        assert_eq!(delivered, 1);
    }
}
