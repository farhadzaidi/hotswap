//! What a spent reset does to the app's active account: an account has room now, so the app checks its
//! active account as a turn end's check does, and moves off it when it is out or near its limit. Nothing
//! follows while auto-swap is off.

use jiff::Timestamp;

use crate::model::AccountKey;
use crate::switching::pick::{self, Candidate, EarlySwitch};

/// What the follow-up to a spend looks at.
#[derive(Debug, Clone, Copy)]
pub struct SpentInput<'a> {
    pub auto_swap: bool,
    /// The app's saved logins, in saved order, with the readings taken.
    pub logins: &'a [Candidate],
    /// The active account; `None` when no saved login is active.
    pub active: Option<&'a AccountKey>,
    /// The early-switch percentage; `None` when the early switch is off.
    pub threshold: Option<u8>,
    pub now: Timestamp,
}

/// What the app does after a reset was spent on one of its accounts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AfterSpend<'a> {
    /// Auto-swap is off, so nothing follows: no switch, and no session or thread carries on.
    AutoSwapOff,
    /// The active account `from` is out, or at the early-switch percentage, so the app switches as an early
    /// check would, to the account choice makes, which need not be the one the reset was spent on.
    Switch {
        from: &'a AccountKey,
        switch: EarlySwitch<'a>,
    },
    /// The active account has room, its usage is unknown, or no saved login is active: the app stays.
    Stay,
    /// The active account `on` is out, and no other account has room.
    StayOut { on: &'a AccountKey },
}

/// Whether the follow-up reads the other accounts: only when the active account is out, signed out, or at
/// the early-switch percentage, as an early check, because the usage endpoint rate-limits each login.
pub fn reads_others(auto_swap: bool, active: Option<&Candidate>, threshold: Option<u8>, now: Timestamp) -> bool {
    auto_swap
        && active.is_some_and(|active| {
            !active.has_room(now)
                || active
                    .usage
                    .is_some_and(|usage| pick::early_reads_others(&usage, threshold, now))
        })
}

/// What the app does after a reset was spent. Unknown usage counts as room, as everywhere: a switch would
/// only trade an account that may have room for one that does.
pub fn after_spend<'a>(input: &SpentInput<'a>) -> AfterSpend<'a> {
    if !input.auto_swap {
        return AfterSpend::AutoSwapOff;
    }
    let Some(active) = input.active else {
        return AfterSpend::Stay;
    };
    if let Some(switch) = pick::early(input.logins, active, input.threshold, input.now) {
        return AfterSpend::Switch { from: active, switch };
    }
    match input.logins.iter().find(|login| &login.key == active) {
        Some(login) if !login.has_room(input.now) => AfterSpend::StayOut { on: active },
        _ => AfterSpend::Stay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::switching::pick::EarlyReason;
    use crate::testing::{key, login, now, signed_out, unknown};

    fn after<'a>(logins: &'a [Candidate], active: Option<&'a AccountKey>, auto_swap: bool) -> AfterSpend<'a> {
        after_spend(&SpentInput {
            auto_swap,
            logins,
            active,
            threshold: Some(90),
            now: now(),
        })
    }

    fn switched_to(after: AfterSpend<'_>) -> Option<(String, EarlyReason)> {
        match after {
            AfterSpend::Switch { switch, .. } => Some((switch.to.key.as_str().replace("/org", ""), switch.reason)),
            _ => None,
        }
    }

    #[test]
    fn an_out_active_account_gives_way_to_the_account_with_the_most_room_not_always_the_spent_one() {
        // `work` holds the spent reset, which cleared its 5-hour window only.
        let logins = [
            login("home", 100.0, 0.0),
            login("work", 0.0, 60.0),
            login("spare", 10.0, 0.0),
        ];
        let active = key("home");
        assert_eq!(
            switched_to(after(&logins, Some(&active), true)),
            Some((String::from("spare"), EarlyReason::ActiveOut))
        );
        let signed_out = [signed_out(login("home", 0.0, 0.0)), login("work", 0.0, 0.0)];
        assert_eq!(
            switched_to(after(&signed_out, Some(&active), true)),
            Some((String::from("work"), EarlyReason::ActiveOut))
        );
    }

    #[test]
    fn an_active_account_near_its_limit_moves_as_an_early_switch_would() {
        let logins = [login("home", 92.0, 0.0), login("work", 0.0, 0.0)];
        assert_eq!(
            switched_to(after(&logins, Some(&key("home")), true)),
            Some((String::from("work"), EarlyReason::NearLimit))
        );
    }

    #[test]
    fn an_active_account_with_room_or_unknown_usage_or_none_saved_keeps_the_app() {
        for active in [login("home", 40.0, 89.0), unknown("home"), login("home", 0.0, 0.0)] {
            let logins = [active.clone(), login("work", 0.0, 0.0)];
            assert_eq!(after(&logins, Some(&key("home")), true), AfterSpend::Stay, "{active:?}");
        }
        let logins = [login("work", 0.0, 0.0), login("home", 100.0, 0.0)];
        assert_eq!(after(&logins, None, true), AfterSpend::Stay);
    }

    #[test]
    fn an_out_active_account_stays_when_no_other_account_has_room() {
        let logins = [login("home", 100.0, 0.0), login("work", 0.0, 100.0)];
        let active = key("home");
        assert_eq!(after(&logins, Some(&active), true), AfterSpend::StayOut { on: &active });
    }

    #[test]
    fn nothing_follows_with_auto_swap_off() {
        let logins = [login("home", 100.0, 0.0), login("work", 0.0, 0.0)];
        assert_eq!(after(&logins, Some(&key("home")), false), AfterSpend::AutoSwapOff);
    }

    #[test]
    fn the_others_are_read_only_when_the_active_account_may_move() {
        let read = |active: Candidate, auto_swap: bool| reads_others(auto_swap, Some(&active), Some(90), now());
        assert!(read(login("home", 100.0, 0.0), true));
        assert!(read(login("home", 0.0, 90.0), true));
        assert!(read(signed_out(login("home", 0.0, 0.0)), true));
        assert!(!read(login("home", 89.0, 0.0), true));
        assert!(!read(unknown("home"), true));
        assert!(!read(login("home", 100.0, 0.0), false));
        assert!(!reads_others(true, None, Some(90), now()));
    }
}
