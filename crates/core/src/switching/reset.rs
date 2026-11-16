//! What a spent reset does to the app's active account: the account has room now, so the app moves to it
//! when the account in use has none, as when an account comes back.

use jiff::Timestamp;

use crate::model::AccountKey;
use crate::switching::pick::Candidate;

/// What the app does after a reset was spent on `spent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterSpend {
    /// The app uses the account already.
    AlreadyOn,
    /// The active account is out or signed out, so the app switches to the account.
    Switch,
    /// The active account has room, or its usage is unknown, or no saved login is active: the app stays, and
    /// the reset waits until it is needed.
    Stay,
}

/// What the app does after a reset was spent on `spent`. `active` is the active account with its reading,
/// or `None` when the app has no saved login active. Unknown usage counts as room, as everywhere: a switch
/// would only trade an account that may have room for one that does.
pub fn after_spend(spent: &AccountKey, active: Option<&Candidate>, now: Timestamp) -> AfterSpend {
    match active {
        Some(active) if &active.key == spent => AfterSpend::AlreadyOn,
        Some(active) if !active.has_room(now) => AfterSpend::Switch,
        Some(_) | None => AfterSpend::Stay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{login, now, signed_out, unknown};

    fn key(name: &str) -> AccountKey {
        login(name, 0.0, 0.0).key
    }

    #[test]
    fn a_reset_spent_on_the_active_account_moves_nothing() {
        assert_eq!(
            after_spend(&key("work"), Some(&login("work", 100.0, 0.0)), now()),
            AfterSpend::AlreadyOn
        );
    }

    #[test]
    fn an_active_account_that_is_out_or_signed_out_gives_way_to_the_account() {
        assert_eq!(
            after_spend(&key("work"), Some(&login("home", 100.0, 0.0)), now()),
            AfterSpend::Switch
        );
        assert_eq!(
            after_spend(&key("work"), Some(&signed_out(login("home", 0.0, 0.0))), now()),
            AfterSpend::Switch
        );
    }

    #[test]
    fn an_active_account_with_room_or_unknown_usage_keeps_the_app_and_the_reset_is_banked() {
        for active in [login("home", 40.0, 99.0), unknown("home")] {
            assert_eq!(
                after_spend(&key("work"), Some(&active), now()),
                AfterSpend::Stay,
                "{active:?}"
            );
        }
        assert_eq!(after_spend(&key("work"), None, now()), AfterSpend::Stay);
    }
}
