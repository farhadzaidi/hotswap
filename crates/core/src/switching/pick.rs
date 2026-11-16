//! Choosing an account: the next account at a limit, the early switch, and the first account back.

use std::cmp::Ordering;
use std::fmt;

use jiff::{SignedDuration, Timestamp};

use crate::model::AccountKey;
use crate::time::shift;
use crate::usage::Usage;

/// One of an app's saved logins, as account choice sees it. Callers pass them in saved order.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub key: AccountKey,
    pub reserve: bool,
    pub signed_out: bool,
    /// `None` when the usage is unknown.
    pub usage: Option<Usage>,
}

impl Candidate {
    /// Not out, and the login works. Unknown usage counts as room.
    pub(super) fn has_room(&self, now: Timestamp) -> bool {
        !self.signed_out && !self.usage.is_some_and(|usage| usage.is_out(now))
    }
}

/// Choosing needs another account to choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooFewAccounts;

/// The account to switch to from `current`: another login with room, preferring accounts that aren't
/// reserves, then the lowest peak usage, then known usage, then saved order starting after `current`.
/// `None` when no other account has room. `current` is `None` when the active account is unknown.
///
/// # Errors
///
/// Returns [`TooFewAccounts`] when fewer than two logins are saved.
pub fn next<'a>(
    logins: &'a [Candidate],
    current: Option<&AccountKey>,
    now: Timestamp,
) -> Result<Option<&'a Candidate>, TooFewAccounts> {
    if logins.len() < 2 {
        return Err(TooFewAccounts);
    }
    Ok(ranked(logins, current, now, |login| login.has_room(now)))
}

/// Why an early check switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarlyReason {
    /// The active account is out, so the switch follows the usual choice.
    ActiveOut,
    /// The active account is at the early-switch percentage, and another account is below it.
    NearLimit,
}

impl fmt::Display for EarlyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            EarlyReason::ActiveOut => "the active account is out",
            EarlyReason::NearLimit => "the active account is near its limit",
        })
    }
}

/// An early check's choice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EarlySwitch<'a> {
    pub to: &'a Candidate,
    pub reason: EarlyReason,
}

/// Whether an early check is due: none ran within `spacing`. One check covers every session of an app,
/// because the usage endpoint rate-limits each login after a few calls.
fn early_check_due(last_check: Option<Timestamp>, spacing: SignedDuration, now: Timestamp) -> bool {
    last_check.is_none_or(|last| now >= shift(last, spacing))
}

/// What a turn showed about the active account's usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageSign {
    /// Nothing: the turn ended as any other does.
    Ordinary,
    /// The session was just told its 5-hour window is nearly used. The account still has room.
    NearLimit,
    /// The turn reached a usage limit.
    Limit,
}

/// What a turn end's check looks at.
#[derive(Debug, Clone, Copy)]
pub struct CheckInput {
    pub auto_swap: bool,
    pub saved_logins: usize,
    /// The early-switch percentage; `None` when the early switch is off.
    pub threshold: Option<u8>,
    pub sign: UsageSign,
    pub last_check: Option<Timestamp>,
    pub spacing: SignedDuration,
    pub now: Timestamp,
}

/// How a turn end's check reads the active account's usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckRead {
    /// A recent reading will do.
    Recent,
    /// The turn reached a limit, so only a new reading tells whether the account is out.
    Fresh,
}

/// Whether a turn end checks the active account's usage, and how it reads it. A turn that reached a
/// limit skips the spacing and reads fresh. So does one told it nears its limit, while the early switch
/// is on: the account is about to run out, and only the early switch would move off it before then.
/// Otherwise the early check runs when it is on and due.
pub fn turn_end_check(input: &CheckInput) -> Option<CheckRead> {
    if !input.auto_swap || input.saved_logins < 2 {
        return None;
    }
    let early_switch = input.threshold.is_some();
    match input.sign {
        UsageSign::Limit => Some(CheckRead::Fresh),
        UsageSign::NearLimit if early_switch => Some(CheckRead::Fresh),
        UsageSign::NearLimit | UsageSign::Ordinary => {
            (early_switch && early_check_due(input.last_check, input.spacing, input.now)).then_some(CheckRead::Recent)
        }
    }
}

/// Whether a check reads the other accounts: only when the active account is out, or at `threshold`
/// percent or more on either window.
pub fn early_reads_others(active: &Usage, threshold: Option<u8>, now: Timestamp) -> bool {
    active.is_out(now) || threshold.is_some_and(|threshold| active.peak(now) >= f64::from(threshold))
}

/// The check's switch, once it has read every account. An out active account switches as at a limit.
/// Otherwise it moves only off an account at `threshold` percent, only to a known account below it with
/// the most room, never to a reserve account, and never away from a reserve account with room. With the
/// early switch off, only an out account moves.
pub fn early<'a>(
    logins: &'a [Candidate],
    current: &AccountKey,
    threshold: Option<u8>,
    now: Timestamp,
) -> Option<EarlySwitch<'a>> {
    let active = logins.iter().find(|login| &login.key == current)?;
    if !active.has_room(now) {
        let to = next(logins, Some(current), now).ok().flatten()?;
        return Some(EarlySwitch {
            to,
            reason: EarlyReason::ActiveOut,
        });
    }
    let threshold = f64::from(threshold?);
    let active_peak = active.usage?.peak(now);
    if active.reserve || active_peak < threshold {
        return None;
    }
    let to = ranked(logins, Some(current), now, |login| {
        !login.reserve && login.has_room(now) && login.usage.is_some_and(|usage| usage.peak(now) < threshold)
    })?;
    Some(EarlySwitch {
        to,
        reason: EarlyReason::NearLimit,
    })
}

/// When every account is out: the one whose full windows reset soonest, and when it is back. Signed-out
/// logins and accounts with an unknown reset time never count.
pub fn first_back(logins: &[Candidate], now: Timestamp) -> Option<(&Candidate, Timestamp)> {
    logins
        .iter()
        .filter(|login| !login.signed_out)
        .filter_map(|login| Some((login, login.usage?.back_at(now)?)))
        .min_by_key(|&(_, back)| back)
}

/// The best login other than `current` that passes `eligible`, by the account-choice ranking.
fn ranked<'a>(
    logins: &'a [Candidate],
    current: Option<&AccountKey>,
    now: Timestamp,
    eligible: impl Fn(&Candidate) -> bool,
) -> Option<&'a Candidate> {
    let count = logins.len();
    let start = current
        .and_then(|key| logins.iter().position(|login| &login.key == key))
        .map_or(0, |position| position + 1);
    logins
        .iter()
        .enumerate()
        .filter(|(_, login)| current != Some(&login.key) && eligible(login))
        .map(|(index, login)| Ranked {
            login,
            peak: login.usage.map(|usage| usage.peak(now)),
            after_current: (index + count - start) % count,
        })
        .min_by(Ranked::compare)
        .map(|ranked| ranked.login)
}

struct Ranked<'a> {
    login: &'a Candidate,
    /// `None` when the usage is unknown.
    peak: Option<f64>,
    /// Position in saved order, counting from the login after the current one and wrapping around.
    after_current: usize,
}

impl Ranked<'_> {
    fn compare(a: &Self, b: &Self) -> Ordering {
        a.login
            .reserve
            .cmp(&b.login.reserve)
            .then_with(|| match (a.peak, b.peak) {
                (Some(a), Some(b)) => a.total_cmp(&b),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            })
            .then_with(|| a.after_current.cmp(&b.after_current))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::testing::{in_minutes, key, login, now, reserve, signed_out, unknown, usage, window};
    use crate::usage::Window;

    fn next_name(logins: &[Candidate], current: &str) -> Option<String> {
        next(logins, Some(&key(current)), now())
            .unwrap()
            .map(|login| login.key.as_str().replace("/org", ""))
    }

    #[test]
    fn choosing_needs_two_saved_logins() {
        let logins = [login("a", 0.0, 0.0)];
        assert_eq!(next(&logins, Some(&key("a")), now()), Err(TooFewAccounts));
    }

    #[test]
    fn the_account_with_the_lowest_peak_wins() {
        let logins = [login("a", 100.0, 0.0), login("b", 60.0, 10.0), login("c", 20.0, 50.0)];
        assert_eq!(next_name(&logins, "a").as_deref(), Some("c"));
    }

    #[test]
    fn the_current_account_is_never_chosen() {
        let logins = [login("a", 0.0, 0.0), login("b", 90.0, 0.0)];
        assert_eq!(next_name(&logins, "a").as_deref(), Some("b"));
    }

    #[test]
    fn out_and_signed_out_accounts_are_skipped() {
        let logins = [
            login("a", 100.0, 0.0),
            login("b", 100.0, 0.0),
            signed_out(login("c", 0.0, 0.0)),
            login("d", 95.0, 0.0),
        ];
        assert_eq!(next_name(&logins, "a").as_deref(), Some("d"));
    }

    #[test]
    fn nothing_is_chosen_when_no_other_account_has_room() {
        let logins = [login("a", 0.0, 0.0), login("b", 100.0, 0.0), signed_out(unknown("c"))];
        assert_eq!(next_name(&logins, "a"), None);
    }

    #[test]
    fn known_usage_wins_over_unknown_usage() {
        let logins = [login("a", 100.0, 0.0), unknown("b"), login("c", 99.0, 0.0)];
        assert_eq!(next_name(&logins, "a").as_deref(), Some("c"));
    }

    #[test]
    fn unknown_usage_counts_as_room() {
        let logins = [login("a", 100.0, 0.0), unknown("b")];
        assert_eq!(next_name(&logins, "a").as_deref(), Some("b"));
    }

    #[test]
    fn ties_go_to_the_next_account_in_saved_order_after_the_current_one() {
        let logins = [
            login("a", 10.0, 0.0),
            login("b", 10.0, 0.0),
            login("c", 100.0, 0.0),
            login("d", 10.0, 0.0),
        ];
        assert_eq!(next_name(&logins, "c").as_deref(), Some("d"));
        assert_eq!(next_name(&logins, "a").as_deref(), Some("b"));
    }

    #[test]
    fn ties_follow_saved_order_when_the_active_account_is_unknown() {
        let logins = [unknown("a"), unknown("b")];
        let chosen = next(&logins, None, now()).unwrap().unwrap();
        assert_eq!(chosen.key, key("a"));
    }

    #[test]
    fn a_reserve_account_loses_to_any_other_account_with_room() {
        let logins = [
            login("a", 100.0, 0.0),
            reserve(login("r", 0.0, 0.0)),
            login("b", 99.0, 0.0),
        ];
        assert_eq!(next_name(&logins, "a").as_deref(), Some("b"));
    }

    #[test]
    fn a_reserve_account_is_chosen_when_every_other_account_is_out() {
        let logins = [
            login("a", 100.0, 0.0),
            reserve(login("r", 30.0, 0.0)),
            login("b", 100.0, 0.0),
        ];
        assert_eq!(next_name(&logins, "a").as_deref(), Some("r"));
    }

    #[test]
    fn among_reserve_accounts_the_one_with_the_most_room_wins() {
        let logins = [
            login("a", 100.0, 0.0),
            reserve(login("r1", 60.0, 0.0)),
            reserve(login("r2", 10.0, 0.0)),
        ];
        assert_eq!(next_name(&logins, "a").as_deref(), Some("r2"));
    }

    #[test]
    fn the_first_account_back_is_the_one_whose_full_windows_reset_soonest() {
        let mut a = login("a", 100.0, 0.0);
        a.usage = Some(Usage {
            five_hour: Some(window(100.0, 120)),
            weekly: None,
        });
        let mut b = login("b", 100.0, 0.0);
        b.usage = Some(Usage {
            five_hour: Some(window(100.0, 30)),
            weekly: Some(window(100.0, 200)),
        });
        let mut c = login("c", 100.0, 0.0);
        c.usage = Some(Usage {
            five_hour: Some(window(100.0, 90)),
            weekly: Some(window(40.0, 2000)),
        });
        let logins = [a, b, c];
        let (first, back) = first_back(&logins, now()).unwrap();
        assert_eq!(first.key, key("c"));
        assert_eq!(back, in_minutes(90));
    }

    #[test]
    fn signed_out_accounts_never_come_back_first() {
        let logins = [signed_out(login("a", 100.0, 0.0)), unknown("b")];
        assert_eq!(first_back(&logins, now()), None);
    }

    #[test]
    fn an_early_check_is_due_after_the_spacing() {
        let spacing = SignedDuration::from_mins(5);
        assert!(early_check_due(None, spacing, now()));
        assert!(!early_check_due(Some(in_minutes(-4)), spacing, now()));
        assert!(early_check_due(Some(in_minutes(-5)), spacing, now()));
    }

    #[test]
    fn an_early_check_reads_the_others_only_near_or_at_the_limit() {
        assert!(!early_reads_others(&usage(89.0, 50.0), Some(90), now()));
        assert!(early_reads_others(&usage(50.0, 90.0), Some(90), now()));
        assert!(early_reads_others(&usage(100.0, 0.0), Some(95), now()));
    }

    #[test]
    fn an_early_check_moves_to_the_account_with_the_most_room_below_the_percentage() {
        let logins = [login("a", 92.0, 0.0), login("b", 50.0, 0.0), login("c", 20.0, 0.0)];
        let early = early(&logins, &key("a"), Some(90), now()).unwrap();
        assert_eq!(early.to.key, key("c"));
        assert_eq!(early.reason, EarlyReason::NearLimit);
        assert_eq!(early.reason.to_string(), "the active account is near its limit");
    }

    #[test]
    fn an_early_check_stays_below_the_percentage() {
        let logins = [login("a", 89.0, 0.0), login("b", 0.0, 0.0)];
        assert_eq!(early(&logins, &key("a"), Some(90), now()), None);
    }

    #[test]
    fn an_early_check_stays_when_no_other_account_is_below_the_percentage() {
        let logins = [login("a", 92.0, 0.0), login("b", 91.0, 0.0), unknown("c")];
        assert_eq!(early(&logins, &key("a"), Some(90), now()), None);
    }

    #[test]
    fn an_early_check_never_moves_to_a_reserve_account_near_the_limit() {
        let logins = [login("a", 95.0, 0.0), reserve(login("r", 0.0, 0.0))];
        assert_eq!(early(&logins, &key("a"), Some(90), now()), None);
    }

    #[test]
    fn an_early_check_never_moves_away_from_a_reserve_account_with_room() {
        let logins = [reserve(login("r", 95.0, 0.0)), login("b", 0.0, 0.0)];
        assert_eq!(early(&logins, &key("r"), Some(90), now()), None);
    }

    #[test]
    fn an_early_check_moves_off_an_out_account_as_at_a_limit() {
        let logins = [
            reserve(login("r", 100.0, 0.0)),
            login("b", 100.0, 0.0),
            reserve(login("s", 5.0, 0.0)),
        ];
        let early = early(&logins, &key("r"), Some(90), now()).unwrap();
        assert_eq!(early.to.key, key("s"));
        assert_eq!(early.reason, EarlyReason::ActiveOut);
    }

    #[test]
    fn an_early_check_does_nothing_when_the_active_usage_is_unknown() {
        let logins = [unknown("a"), login("b", 0.0, 0.0)];
        assert_eq!(early(&logins, &key("a"), Some(90), now()), None);
    }

    #[test]
    fn with_the_early_switch_off_a_check_moves_only_off_an_out_account() {
        let near = [login("a", 99.0, 0.0), login("b", 0.0, 0.0)];
        assert_eq!(early(&near, &key("a"), None, now()), None);
        assert!(!early_reads_others(&usage(99.0, 0.0), None, now()));
        let out = [login("a", 100.0, 0.0), login("b", 0.0, 0.0)];
        assert_eq!(early(&out, &key("a"), None, now()).unwrap().to.key, key("b"));
        assert!(early_reads_others(&usage(100.0, 0.0), None, now()));
    }

    fn check(limit_reached: bool, last_check: Option<Timestamp>) -> CheckInput {
        CheckInput {
            auto_swap: true,
            saved_logins: 2,
            threshold: Some(90),
            sign: if limit_reached {
                UsageSign::Limit
            } else {
                UsageSign::Ordinary
            },
            last_check,
            spacing: SignedDuration::from_mins(5),
            now: now(),
        }
    }

    #[test]
    fn a_turn_end_checks_recent_usage_once_the_spacing_has_passed() {
        assert_eq!(turn_end_check(&check(false, None)), Some(CheckRead::Recent));
        assert_eq!(turn_end_check(&check(false, Some(in_minutes(-4)))), None);
        assert_eq!(
            turn_end_check(&check(false, Some(in_minutes(-5)))),
            Some(CheckRead::Recent)
        );
    }

    #[test]
    fn a_turn_at_a_limit_skips_the_spacing_and_reads_fresh_even_with_the_early_switch_off() {
        let recent = Some(in_minutes(-1));
        assert_eq!(turn_end_check(&check(true, recent)), Some(CheckRead::Fresh));
        let off = CheckInput {
            threshold: None,
            ..check(true, recent)
        };
        assert_eq!(turn_end_check(&off), Some(CheckRead::Fresh));
        assert_eq!(
            turn_end_check(&CheckInput {
                sign: UsageSign::Ordinary,
                ..off
            }),
            None
        );
    }

    #[test]
    fn a_turn_told_it_nears_its_limit_skips_the_spacing_and_reads_fresh_while_the_early_switch_is_on() {
        let near = CheckInput {
            sign: UsageSign::NearLimit,
            ..check(false, Some(in_minutes(-1)))
        };
        assert_eq!(turn_end_check(&near), Some(CheckRead::Fresh));
        let off = CheckInput {
            threshold: None,
            ..near
        };
        assert_eq!(turn_end_check(&off), None);
        let no_auto_swap = CheckInput {
            auto_swap: false,
            ..near
        };
        assert_eq!(turn_end_check(&no_auto_swap), None);
    }

    #[test]
    fn no_turn_end_checks_without_auto_swap_or_a_second_login() {
        for input in [
            CheckInput {
                auto_swap: false,
                ..check(true, None)
            },
            CheckInput {
                saved_logins: 1,
                ..check(true, None)
            },
        ] {
            assert_eq!(turn_end_check(&input), None);
        }
    }

    fn arb_window() -> impl Strategy<Value = Option<Window>> {
        proptest::option::of(
            (0.0..=120.0f64, proptest::option::of(-600i64..6000)).prop_map(|(used, reset)| Window {
                used_percent: used,
                resets_at: reset.map(in_minutes),
            }),
        )
    }

    fn arb_logins() -> impl Strategy<Value = Vec<Candidate>> {
        let login = (
            any::<bool>(),
            proptest::bool::weighted(0.15),
            proptest::option::weighted(0.85, (arb_window(), arb_window())),
        );
        proptest::collection::vec(login, 2..8).prop_map(|logins| {
            logins
                .into_iter()
                .enumerate()
                .map(|(i, (reserve, signed_out, usage))| Candidate {
                    key: key(&format!("acct{i}")),
                    reserve,
                    signed_out,
                    usage: usage.map(|(five_hour, weekly)| Usage { five_hour, weekly }),
                })
                .collect()
        })
    }

    proptest! {
        #[test]
        fn the_choice_is_never_the_current_account(logins in arb_logins(), current in 0usize..8) {
            let current = &logins[current % logins.len()].key;
            if let Some(chosen) = next(&logins, Some(current), now()).unwrap() {
                prop_assert_ne!(&chosen.key, current);
            }
        }

        #[test]
        fn the_choice_always_has_room(logins in arb_logins(), current in 0usize..8) {
            let current = &logins[current % logins.len()].key;
            if let Some(chosen) = next(&logins, Some(current), now()).unwrap() {
                prop_assert!(chosen.has_room(now()));
            }
        }

        #[test]
        fn an_account_is_chosen_whenever_another_has_room(logins in arb_logins(), current in 0usize..8) {
            let current = &logins[current % logins.len()].key;
            let any_room = logins.iter().any(|l| &l.key != current && l.has_room(now()));
            prop_assert_eq!(next(&logins, Some(current), now()).unwrap().is_some(), any_room);
        }

        #[test]
        fn a_reserve_is_chosen_only_when_every_other_non_reserve_lacks_room(
            logins in arb_logins(),
            current in 0usize..8,
        ) {
            let current = &logins[current % logins.len()].key;
            if let Some(chosen) = next(&logins, Some(current), now()).unwrap()
                && chosen.reserve
            {
                prop_assert!(logins
                    .iter()
                    .filter(|l| &l.key != current && !l.reserve)
                    .all(|l| !l.has_room(now())));
            }
        }

        #[test]
        fn no_other_account_with_room_has_a_lower_known_peak(logins in arb_logins(), current in 0usize..8) {
            let current = &logins[current % logins.len()].key;
            if let Some(chosen) = next(&logins, Some(current), now()).unwrap()
                && let Some(chosen_usage) = chosen.usage
            {
                let chosen_peak = chosen_usage.peak(now());
                let rivals = logins
                    .iter()
                    .filter(|l| &l.key != current && l.has_room(now()) && l.reserve == chosen.reserve);
                for usage in rivals.filter_map(|l| l.usage) {
                    prop_assert!(usage.peak(now()) >= chosen_peak);
                }
            }
        }

        #[test]
        fn an_early_switch_near_the_limit_never_involves_a_reserve(
            logins in arb_logins(),
            current in 0usize..8,
            threshold in 50u8..=99,
        ) {
            let current = &logins[current % logins.len()];
            if let Some(early) = early(&logins, &current.key, Some(threshold), now()) {
                prop_assert_ne!(&early.to.key, &current.key);
                prop_assert!(early.to.has_room(now()));
                if early.reason == EarlyReason::NearLimit {
                    prop_assert!(!early.to.reserve);
                    prop_assert!(!current.reserve);
                    prop_assert!(early.to.usage.is_some_and(|u| u.peak(now()) < f64::from(threshold)));
                }
            }
        }

        #[test]
        fn the_first_account_back_is_out_and_signed_in(logins in arb_logins()) {
            if let Some((first, back)) = first_back(&logins, now()) {
                prop_assert!(!first.signed_out);
                prop_assert!(!first.has_room(now()));
                prop_assert!(back > now());
            }
        }
    }
}
