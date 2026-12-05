//! An app's active login became an account hotswap didn't switch to itself: a sign-in, or a login made in
//! the app. That account may be out already, and the app's next turn would then fail at its limit, so its
//! usage is read at once and the app moves off it as it would at a limit.

use std::fmt;

use jiff::Timestamp;

use crate::model::{AccountKey, App};
use crate::switching::limit;
use crate::switching::pick::{self, Candidate};
use crate::usage::Usage;

/// How the account became the app's active one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    /// A sign-in through hotswap, whose result tells the person what became of the account.
    SignIn,
    /// A new login the daemon noticed in the app's files, such as after Claude Code's `/login`.
    Noticed,
}

impl fmt::Display for Arrival {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Arrival::SignIn => "signed in",
            Arrival::Noticed => "login changed",
        })
    }
}

/// Whether the new login's usage is read. A sign-in's result says whether the account is out, so it is read
/// whenever the app auto-swaps at all. A noticed login is read only when auto-swap could act on it, because
/// the usage endpoint rate-limits each login after a few calls.
pub fn reads_usage(arrival: Arrival, app: App, auto_swap: bool, saved_logins: usize) -> bool {
    app.auto_swaps()
        && match arrival {
            Arrival::SignIn => true,
            Arrival::Noticed => limit::reads_usage(auto_swap, saved_logins),
        }
}

/// Whether the other accounts are read: only when the new account is out and auto-swap could move off it.
pub fn reads_others(active: &Usage, auto_swap: bool, saved_logins: usize, now: Timestamp) -> bool {
    active.is_out(now) && limit::reads_usage(auto_swap, saved_logins)
}

/// Why the app stays on a new login that is out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StayReason {
    AutoSwapOff,
    /// No other account has room, or no other account is saved.
    NoAccountWithRoom,
}

impl fmt::Display for StayReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            StayReason::AutoSwapOff => "auto-swap is off",
            StayReason::NoAccountWithRoom => "no other account has room",
        })
    }
}

/// What the app does about a new login that is out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Then<'a> {
    Switch(&'a Candidate),
    Stay(StayReason),
}

/// A new login that is out, and what follows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutLogin<'a> {
    /// When the account is back; `None` when a full window's reset time is unknown.
    pub back_at: Option<Timestamp>,
    pub then: Then<'a>,
}

/// What follows a new active login, `active`, among the app's saved logins: `None` when it has room or its
/// usage is unknown. An out account gives way to the account the usual choice makes, which takes reserves
/// into account. Only usage counts: the sign-in that just made the login is the newest word on whether it
/// works.
pub fn decide<'a>(
    logins: &'a [Candidate],
    active: &AccountKey,
    auto_swap: bool,
    now: Timestamp,
) -> Option<OutLogin<'a>> {
    let usage = logins.iter().find(|login| &login.key == active)?.usage?;
    if !usage.is_out(now) {
        return None;
    }
    let then = if auto_swap {
        match pick::next(logins, Some(active), now) {
            Ok(Some(to)) => Then::Switch(to),
            Ok(None) | Err(pick::TooFewAccounts) => Then::Stay(StayReason::NoAccountWithRoom),
        }
    } else {
        Then::Stay(StayReason::AutoSwapOff)
    };
    Some(OutLogin {
        back_at: usage.back_at(now),
        then,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{in_minutes, key, login, now, reserve, signed_out, unknown, usage};

    fn switches_to(logins: &[Candidate], active: &str) -> Option<String> {
        match decide(logins, &key(active), true, now())?.then {
            Then::Switch(to) => Some(to.key.as_str().replace("/org", "")),
            Then::Stay(_) => None,
        }
    }

    #[test]
    fn a_new_login_with_room_or_unknown_usage_changes_nothing() {
        let logins = [login("new", 60.0, 99.0), unknown("other"), login("third", 0.0, 0.0)];
        assert_eq!(decide(&logins, &key("new"), true, now()), None);
        assert_eq!(decide(&logins, &key("other"), true, now()), None);
    }

    #[test]
    fn a_new_login_that_is_out_moves_to_the_account_with_the_most_room() {
        let logins = [login("a", 50.0, 0.0), login("new", 100.0, 10.0), login("b", 5.0, 0.0)];
        assert_eq!(switches_to(&logins, "new").as_deref(), Some("b"));
        let out = decide(&logins, &key("new"), true, now()).unwrap();
        assert_eq!(out.back_at, Some(in_minutes(60)));
    }

    #[test]
    fn a_reserve_account_is_chosen_only_when_every_other_account_is_out() {
        let logins = [
            reserve(login("r", 0.0, 0.0)),
            login("new", 100.0, 0.0),
            login("b", 90.0, 0.0),
        ];
        assert_eq!(switches_to(&logins, "new").as_deref(), Some("b"));
        let logins = [
            reserve(login("r", 0.0, 0.0)),
            login("new", 100.0, 0.0),
            login("b", 100.0, 0.0),
        ];
        assert_eq!(switches_to(&logins, "new").as_deref(), Some("r"));
    }

    #[test]
    fn with_no_other_account_with_room_the_app_stays_and_says_when_the_account_is_back() {
        let logins = [
            login("new", 100.0, 0.0),
            login("b", 100.0, 0.0),
            signed_out(login("c", 0.0, 0.0)),
        ];
        let out = decide(&logins, &key("new"), true, now()).unwrap();
        assert_eq!(out.then, Then::Stay(StayReason::NoAccountWithRoom));
        assert_eq!(out.back_at, Some(in_minutes(60)));
        let alone = [login("new", 100.0, 0.0)];
        assert_eq!(
            decide(&alone, &key("new"), true, now()).unwrap().then,
            Then::Stay(StayReason::NoAccountWithRoom)
        );
    }

    #[test]
    fn with_auto_swap_off_the_app_stays_on_an_out_account() {
        let logins = [login("new", 0.0, 100.0), login("b", 0.0, 0.0)];
        let out = decide(&logins, &key("new"), false, now()).unwrap();
        assert_eq!(out.then, Then::Stay(StayReason::AutoSwapOff));
        assert_eq!(out.back_at, Some(in_minutes(3 * 24 * 60)));
    }

    #[test]
    fn a_sign_in_reads_usage_whenever_the_app_auto_swaps_and_a_noticed_login_only_when_it_could_switch() {
        assert!(reads_usage(Arrival::SignIn, App::ClaudeCode, false, 1));
        assert!(reads_usage(Arrival::SignIn, App::Codex, true, 2));
        assert!(!reads_usage(Arrival::SignIn, App::ClaudeDesktop, true, 2));
        assert!(reads_usage(Arrival::Noticed, App::Codex, true, 2));
        assert!(!reads_usage(Arrival::Noticed, App::Codex, false, 2));
        assert!(!reads_usage(Arrival::Noticed, App::ClaudeCode, true, 1));
    }

    #[test]
    fn the_other_accounts_are_read_only_when_the_new_login_is_out_and_auto_swap_could_move_off_it() {
        let out = usage(100.0, 0.0);
        assert!(reads_others(&out, true, 2, now()));
        assert!(!reads_others(&out, false, 2, now()));
        assert!(!reads_others(&out, true, 1, now()));
        assert!(!reads_others(&usage(99.0, 0.0), true, 2, now()));
    }
}
