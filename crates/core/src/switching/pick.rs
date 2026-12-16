//! Choosing an account: the next account at a limit, the early switch, and the first account back.

use std::cmp::Ordering;
use std::fmt;

use jiff::{SignedDuration, Timestamp};

use crate::model::{AccountKey, SignedOutReason};
use crate::time::shift;
use crate::usage::Usage;
use crate::usage::cache::Freshness;

/// The usage points added to the other Claude app's account, so a choice takes it only when it has this much
/// more room than the rest. Two apps on one account drain its 5-hour window twice as fast.
const OTHER_APP_POINTS: f64 = 20.0;

/// Accounts within this many usage points of the best one are a near tie, which the weekly reset can break.
const NEAR_TIE_POINTS: f64 = 10.0;

/// The highest peak usage at which a near tie is broken by the weekly reset, so the choice doesn't land on
/// an account close to the early-switch percentage.
const NEAR_TIE_MAX_PERCENT: f64 = 75.0;

/// Weekly resets are compared in steps of this length, counted from now: a near tie goes to an account only
/// when its reset falls in an earlier step.
const WEEKLY_RESET_STEP: SignedDuration = SignedDuration::from_hours(12);

/// One of an app's saved logins, as account choice sees it. Callers pass them in saved order.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub key: AccountKey,
    /// Why the login is marked signed out; `None` while it works.
    pub signed_out: Option<SignedOutReason>,
    /// `None` when the usage is unknown.
    pub usage: Option<Usage>,
    /// The other Claude app was last seen using this account, so a choice spares it.
    pub other_app: bool,
}

impl Candidate {
    /// Not out, and the login works. Unknown usage counts as room.
    pub(super) fn has_room(&self, now: Timestamp) -> bool {
        self.signed_out.is_none() && !self.usage.is_some_and(|usage| usage.is_out(now))
    }
}

/// Why account choice passes over an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    SignedOut(SignedOutReason),
    /// Out, and back when its full windows reset, when that is known.
    Out {
        back_at: Option<Timestamp>,
    },
}

/// Why each login other than `current` can't be chosen, in saved order. A login with room is left out.
pub fn skipped<'a>(
    logins: &'a [Candidate],
    current: Option<&AccountKey>,
    now: Timestamp,
) -> Vec<(&'a AccountKey, Skip)> {
    logins
        .iter()
        .filter(|login| current != Some(&login.key) && !login.has_room(now))
        .map(|login| {
            let skip = match login.signed_out {
                Some(reason) => Skip::SignedOut(reason),
                None => Skip::Out {
                    back_at: login.usage.and_then(|usage| usage.back_at(now)),
                },
            };
            (&login.key, skip)
        })
        .collect()
}

/// Choosing needs another account to choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooFewAccounts;

/// The account to switch to from `current`: another login with room, by the account-choice ranking
/// ([`ranked`]). `threshold` is the early-switch percentage, `None` when the early switch is off.
/// `None` when no other account has room. `current` is `None` when the active account is unknown.
///
/// # Errors
///
/// Returns [`TooFewAccounts`] when fewer than two logins are saved.
pub fn next<'a>(
    logins: &'a [Candidate],
    current: Option<&AccountKey>,
    threshold: Option<u8>,
    now: Timestamp,
) -> Result<Option<&'a Candidate>, TooFewAccounts> {
    Ok(choose(logins, current, threshold, now)?.map(|choice| choice.login))
}

/// As [`next`], with why the ranking chose the account, which a switch by hand says.
///
/// # Errors
///
/// Returns [`TooFewAccounts`] when fewer than two logins are saved.
pub fn choose<'a>(
    logins: &'a [Candidate],
    current: Option<&AccountKey>,
    threshold: Option<u8>,
    now: Timestamp,
) -> Result<Option<Choice<'a>>, TooFewAccounts> {
    if logins.len() < 2 {
        return Err(TooFewAccounts);
    }
    Ok(ranked(logins, current, threshold, now, |login| login.has_room(now)))
}

/// An account the ranking chose, and why.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Choice<'a> {
    pub login: &'a Candidate,
    pub why: Why,
}

/// Why the ranking chose an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// No other account has room.
    OnlyOneWithRoom,
    /// The lowest peak usage, with the other Claude app's account counted as fuller.
    MostRoom,
    /// A near tie on room, won by the weekly window that resets first.
    WeeklyResetsFirst,
    /// No account's usage is known, so the next in saved order.
    NextInLine,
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

/// What prompted the check, and what it showed about the active account's usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageSign {
    /// Nothing: the turn ended as any other does.
    Ordinary,
    /// The session was just told its 5-hour window is nearly used. The account still has room.
    NearLimit,
    /// The turn reached a usage limit.
    Limit,
    /// hotswap just read the active account's usage from the service for some other reason, such as a
    /// list. The reading is new, so the check reuses it rather than asking again.
    FreshReading,
}

/// What a check of the active account looks at.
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

/// Whether hotswap checks the active account's usage, and how it reads it. A turn that reached a limit
/// skips the spacing and reads fresh. So does one told it nears its limit, while the early switch is on:
/// the account is about to run out, and only the early switch would move off it before then. A fresh
/// reading taken for another reason is checked at once, reused: it costs no call, and an out account
/// moves even with the early switch off. Otherwise the early check runs when it is on and due.
pub fn turn_end_check(input: &CheckInput) -> Option<Freshness> {
    if !input.auto_swap || input.saved_logins < 2 {
        return None;
    }
    let early_switch = input.threshold.is_some();
    match input.sign {
        UsageSign::Limit => Some(Freshness::Fresh),
        UsageSign::NearLimit if early_switch => Some(Freshness::Fresh),
        UsageSign::FreshReading => Some(Freshness::Recent),
        UsageSign::NearLimit | UsageSign::Ordinary => {
            (early_switch && early_check_due(input.last_check, input.spacing, input.now)).then_some(Freshness::Recent)
        }
    }
}

/// Whether a check reads the other accounts: only when the active account is out, or at `threshold`
/// percent or more on either window.
pub fn early_reads_others(active: &Usage, threshold: Option<u8>, now: Timestamp) -> bool {
    active.is_out(now) || threshold.is_some_and(|threshold| active.peak(now) >= f64::from(threshold))
}

/// The check's switch, once it has read every account. An out active account switches as at a limit.
/// Otherwise it moves only off an account at `threshold` percent, and only to a known account below it,
/// chosen by the usual ranking. With the early switch off, only an out account moves.
pub fn early<'a>(
    logins: &'a [Candidate],
    current: &AccountKey,
    threshold: Option<u8>,
    now: Timestamp,
) -> Option<EarlySwitch<'a>> {
    let active = logins.iter().find(|login| &login.key == current)?;
    if !active.has_room(now) {
        let to = next(logins, Some(current), threshold, now).ok().flatten()?;
        return Some(EarlySwitch {
            to,
            reason: EarlyReason::ActiveOut,
        });
    }
    let percent = f64::from(threshold?);
    let active_peak = active.usage?.peak(now);
    if active_peak < percent {
        return None;
    }
    let to = ranked(logins, Some(current), threshold, now, |login| {
        login.has_room(now) && login.usage.is_some_and(|usage| usage.peak(now) < percent)
    })?
    .login;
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
        .filter(|login| login.signed_out.is_none())
        .filter_map(|login| Some((login, login.usage?.back_at(now)?)))
        .min_by_key(|&(_, back)| back)
}

/// The best login other than `current` that passes `eligible`, by the account-choice ranking: known usage
/// below `threshold` first, then known usage at or above it, then unknown usage; within those, the lowest
/// peak, counting the other Claude app's account as fuller; then any account before the other app's; then
/// saved order starting after `current`. A near tie then goes to the account whose weekly window resets
/// first, since its unused room expires first.
fn ranked<'a>(
    logins: &'a [Candidate],
    current: Option<&AccountKey>,
    threshold: Option<u8>,
    now: Timestamp,
    eligible: impl Fn(&Candidate) -> bool,
) -> Option<Choice<'a>> {
    let count = logins.len();
    let start = current
        .and_then(|key| logins.iter().position(|login| &login.key == key))
        .map_or(0, |position| position + 1);
    let mut ranked: Vec<Ranked<'_>> = logins
        .iter()
        .enumerate()
        .filter(|(_, login)| current != Some(&login.key) && eligible(login))
        .map(|(index, login)| Ranked::new(login, threshold, (index + count - start) % count, now))
        .collect();
    ranked.sort_by(Ranked::compare);
    let (best, rest) = ranked.split_first()?;
    let choice = |chosen: &Ranked<'a>, why: Why| {
        let why = match (rest.is_empty(), chosen.peak) {
            (true, _) => Why::OnlyOneWithRoom,
            (false, None) => Why::NextInLine,
            (false, Some(_)) => why,
        };
        Some(Choice {
            login: chosen.login,
            why,
        })
    };
    let Some(best_peak) = best
        .peak
        .filter(|&peak| !best.login.other_app && peak <= NEAR_TIE_MAX_PERCENT)
    else {
        return choice(best, Why::MostRoom);
    };
    let near_tie = |rival: &&Ranked<'_>| {
        rival.tier == best.tier
            && !rival.login.other_app
            && rival
                .peak
                .is_some_and(|peak| peak <= NEAR_TIE_MAX_PERCENT && peak - best_peak <= NEAR_TIE_POINTS)
    };
    let (chosen, why) = rest
        .iter()
        .filter(near_tie)
        .fold((best, Why::MostRoom), |(chosen, why), rival| {
            if resets_sooner(rival.weekly_step, chosen.weekly_step) {
                (rival, Why::WeeklyResetsFirst)
            } else {
                (chosen, why)
            }
        });
    choice(chosen, why)
}

/// Whether a weekly reset in step `a` comes before one in step `b`; no reset comes last.
fn resets_sooner(a: Option<i64>, b: Option<i64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a < b,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// Where a login stands among the others, as account choice ranks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    /// Known usage below the early-switch percentage, or any known usage with the early switch off.
    Below,
    /// Known usage at or above the early-switch percentage, which the next early check would leave.
    AtThreshold,
    Unknown,
}

struct Ranked<'a> {
    login: &'a Candidate,
    tier: Tier,
    /// `None` when the usage is unknown.
    peak: Option<f64>,
    /// The 12-hour step from now in which the weekly window resets; `None` with no reset ahead.
    weekly_step: Option<i64>,
    /// Position in saved order, counting from the login after the current one and wrapping around.
    after_current: usize,
}

impl<'a> Ranked<'a> {
    fn new(login: &'a Candidate, threshold: Option<u8>, after_current: usize, now: Timestamp) -> Self {
        let peak = login.usage.map(|usage| usage.peak(now));
        let tier = match peak {
            None => Tier::Unknown,
            Some(peak) if threshold.is_some_and(|threshold| peak >= f64::from(threshold)) => Tier::AtThreshold,
            Some(_) => Tier::Below,
        };
        let weekly_step = login
            .usage
            .and_then(|usage| usage.weekly?.resets_at)
            .filter(|&at| at > now)
            .map(|at| at.duration_since(now).as_secs() / WEEKLY_RESET_STEP.as_secs());
        Self {
            login,
            tier,
            peak,
            weekly_step,
            after_current,
        }
    }

    /// The peak the ranking compares: the other Claude app's account counts as fuller.
    fn ranked_peak(&self) -> Option<f64> {
        let spared = if self.login.other_app { OTHER_APP_POINTS } else { 0.0 };
        self.peak.map(|peak| peak + spared)
    }

    fn compare(a: &Self, b: &Self) -> Ordering {
        let by_peak = match (a.ranked_peak(), b.ranked_peak()) {
            (Some(a), Some(b)) => a.total_cmp(&b),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        a.tier
            .cmp(&b.tier)
            .then(by_peak)
            .then_with(|| a.login.other_app.cmp(&b.login.other_app))
            .then_with(|| a.after_current.cmp(&b.after_current))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::testing::{in_minutes, key, login, now, signed_out, unknown, usage, window};
    use crate::usage::Window;

    fn next_name(logins: &[Candidate], current: &str) -> Option<String> {
        chosen(logins, current, None)
    }

    /// The choice from `current` with the early switch at `threshold`.
    fn chosen(logins: &[Candidate], current: &str, threshold: Option<u8>) -> Option<String> {
        next(logins, Some(&key(current)), threshold, now())
            .unwrap()
            .map(|login| login.key.as_str().replace("/org", ""))
    }

    /// The other Claude app's account.
    fn other_app(login: Candidate) -> Candidate {
        Candidate {
            other_app: true,
            ..login
        }
    }

    /// A login at `percent` on its 5-hour window, whose weekly window resets in `hours`.
    fn resetting(name: &str, percent: f64, hours: i64) -> Candidate {
        let mut login = login(name, percent, 0.0);
        login.usage = Some(Usage {
            five_hour: Some(window(percent, 60)),
            weekly: Some(window(0.0, hours * 60)),
        });
        login
    }

    #[test]
    fn choosing_needs_two_saved_logins() {
        let logins = [login("a", 0.0, 0.0)];
        assert_eq!(next(&logins, Some(&key("a")), None, now()), Err(TooFewAccounts));
    }

    #[test]
    fn each_other_account_without_room_says_why_in_saved_order() {
        let mut expired = login("c", 0.0, 0.0);
        expired.signed_out = Some(SignedOutReason::Expired);
        let logins = [
            login("a", 100.0, 0.0),
            login("b", 100.0, 0.0),
            expired,
            login("d", 10.0, 0.0),
            unknown("e"),
        ];
        let skipped: Vec<(String, Skip)> = skipped(&logins, Some(&key("a")), now())
            .into_iter()
            .map(|(key, skip)| (key.as_str().replace("/org", ""), skip))
            .collect();
        assert_eq!(
            skipped,
            [
                (
                    String::from("b"),
                    Skip::Out {
                        back_at: Some(in_minutes(60))
                    }
                ),
                (String::from("c"), Skip::SignedOut(SignedOutReason::Expired)),
            ]
        );
    }

    #[test]
    fn the_other_claude_apps_account_counts_as_twenty_points_fuller() {
        let spared = |b: f64, c: f64| {
            [
                login("a", 100.0, 0.0),
                other_app(login("b", b, 0.0)),
                login("c", c, 0.0),
            ]
        };
        assert_eq!(next_name(&spared(10.0, 25.0), "a").as_deref(), Some("c"));
        assert_eq!(next_name(&spared(0.0, 25.0), "a").as_deref(), Some("b"));
        // At exactly 20 points it ties, and loses the tie whatever the saved order.
        assert_eq!(next_name(&spared(0.0, 20.0), "a").as_deref(), Some("c"));
        let reordered = [
            login("a", 100.0, 0.0),
            login("c", 20.0, 0.0),
            other_app(login("b", 0.0, 0.0)),
        ];
        assert_eq!(next_name(&reordered, "a").as_deref(), Some("c"));
    }

    #[test]
    fn the_other_claude_apps_account_is_chosen_when_it_alone_has_room() {
        let logins = [
            login("a", 100.0, 0.0),
            other_app(login("b", 50.0, 0.0)),
            login("c", 100.0, 0.0),
        ];
        assert_eq!(next_name(&logins, "a").as_deref(), Some("b"));
    }

    #[test]
    fn the_other_claude_apps_account_loses_a_tie_on_unknown_usage() {
        let logins = [login("a", 100.0, 0.0), other_app(unknown("b")), unknown("c")];
        assert_eq!(next_name(&logins, "a").as_deref(), Some("c"));
    }

    #[test]
    fn accounts_below_the_early_switch_percentage_come_before_the_rest() {
        let logins = [
            login("a", 100.0, 0.0),
            other_app(login("b", 75.0, 0.0)),
            login("c", 94.0, 0.0),
        ];
        assert_eq!(chosen(&logins, "a", Some(90)).as_deref(), Some("b"));
        assert_eq!(
            chosen(&logins, "a", None).as_deref(),
            Some("c"),
            "with the early switch off"
        );
        let unknown_last = [login("a", 100.0, 0.0), unknown("b"), login("c", 95.0, 0.0)];
        assert_eq!(chosen(&unknown_last, "a", Some(90)).as_deref(), Some("c"));
    }

    #[test]
    fn a_choice_says_why_the_ranking_made_it() {
        let why = |b: Candidate, c: Candidate| {
            let logins = [login("a", 100.0, 0.0), b, c];
            choose(&logins, Some(&key("a")), Some(90), now()).unwrap().unwrap().why
        };
        assert_eq!(why(login("b", 30.0, 0.0), login("c", 10.0, 0.0)), Why::MostRoom);
        assert_eq!(why(login("b", 100.0, 0.0), login("c", 60.0, 0.0)), Why::OnlyOneWithRoom);
        assert_eq!(why(login("b", 100.0, 0.0), unknown("c")), Why::OnlyOneWithRoom);
        assert_eq!(
            why(resetting("b", 10.0, 140), resetting("c", 18.0, 30)),
            Why::WeeklyResetsFirst
        );
        assert_eq!(why(resetting("b", 10.0, 30), resetting("c", 18.0, 140)), Why::MostRoom);
        assert_eq!(why(unknown("b"), unknown("c")), Why::NextInLine);
        assert_eq!(why(unknown("b"), login("c", 95.0, 0.0)), Why::MostRoom);
    }

    #[test]
    fn a_near_tie_with_the_best_account_can_pass_over_the_other_apps_account_ranked_between_them() {
        // b is best; d is the other app's account, with no usage, so it ranks as 20; c is within 10 points
        // of b and resets first, so it wins, though d has the more room before its 20 points.
        let logins = [
            login("a", 100.0, 0.0),
            resetting("b", 17.0, 140),
            resetting("c", 21.0, 30),
            other_app(login("d", 0.0, 0.0)),
        ];
        assert_eq!(chosen(&logins, "a", None).as_deref(), Some("c"));
    }

    #[test]
    fn among_near_ties_the_account_whose_weekly_window_resets_first_wins() {
        let pick = |b: Candidate, c: Candidate| chosen(&[login("a", 100.0, 0.0), b, c], "a", Some(90));
        assert_eq!(
            pick(resetting("b", 10.0, 140), resetting("c", 18.0, 30)).as_deref(),
            Some("c")
        );
        assert_eq!(
            pick(resetting("b", 10.0, 140), resetting("c", 25.0, 30)).as_deref(),
            Some("b"),
            "more than 10 points apart"
        );
        assert_eq!(
            pick(resetting("b", 10.0, 140), resetting("c", 15.0, 134)).as_deref(),
            Some("b"),
            "in the same 12-hour step"
        );
        assert_eq!(
            pick(resetting("b", 78.0, 140), resetting("c", 80.0, 30)).as_deref(),
            Some("b"),
            "above 75%, room decides"
        );
        assert_eq!(
            pick(resetting("b", 70.0, 140), resetting("c", 78.0, 30)).as_deref(),
            Some("b"),
            "never a rival above 75%"
        );
        assert_eq!(
            pick(resetting("b", 10.0, 20), resetting("c", 18.0, -1)).as_deref(),
            Some("b"),
            "a reset time already past counts as no reset"
        );
        assert_eq!(
            pick(resetting("b", 10.0, 140), other_app(resetting("c", 0.0, 30))).as_deref(),
            Some("b"),
            "never the other app's account"
        );
        assert_eq!(
            pick(other_app(resetting("b", 0.0, 140)), resetting("c", 25.0, 30)).as_deref(),
            Some("b"),
            "the other app's account, more than 20 points ahead, keeps its win"
        );
        let early_tier = [
            login("a", 100.0, 0.0),
            resetting("b", 45.0, 140),
            resetting("c", 55.0, 30),
        ];
        assert_eq!(
            chosen(&early_tier, "a", Some(50)).as_deref(),
            Some("b"),
            "never a rival an early switch would leave"
        );
    }

    #[test]
    fn the_earliest_of_several_near_ties_wins_and_a_tie_keeps_the_ranking() {
        let logins = [
            login("a", 100.0, 0.0),
            resetting("b", 10.0, 140),
            resetting("c", 12.0, 50),
            resetting("d", 14.0, 30),
            resetting("e", 16.0, 30),
        ];
        assert_eq!(next_name(&logins, "a").as_deref(), Some("d"));
    }

    #[test]
    fn codex_without_another_app_still_breaks_near_ties_by_the_weekly_reset() {
        let logins = [
            login("a", 100.0, 0.0),
            resetting("b", 5.0, 100),
            resetting("c", 12.0, 10),
        ];
        assert_eq!(chosen(&logins, "a", Some(90)).as_deref(), Some("c"));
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
        let chosen = next(&logins, None, None, now()).unwrap().unwrap();
        assert_eq!(chosen.key, key("a"));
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
    fn an_early_check_moves_off_an_out_account_as_at_a_limit() {
        let logins = [login("a", 100.0, 0.0), login("b", 100.0, 0.0), login("c", 95.0, 0.0)];
        let early = early(&logins, &key("a"), Some(90), now()).unwrap();
        assert_eq!(early.to.key, key("c"));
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
        assert_eq!(turn_end_check(&check(false, None)), Some(Freshness::Recent));
        assert_eq!(turn_end_check(&check(false, Some(in_minutes(-4)))), None);
        assert_eq!(
            turn_end_check(&check(false, Some(in_minutes(-5)))),
            Some(Freshness::Recent)
        );
    }

    #[test]
    fn a_turn_at_a_limit_skips_the_spacing_and_reads_fresh_even_with_the_early_switch_off() {
        let recent = Some(in_minutes(-1));
        assert_eq!(turn_end_check(&check(true, recent)), Some(Freshness::Fresh));
        let off = CheckInput {
            threshold: None,
            ..check(true, recent)
        };
        assert_eq!(turn_end_check(&off), Some(Freshness::Fresh));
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
        assert_eq!(turn_end_check(&near), Some(Freshness::Fresh));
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
    fn a_fresh_reading_is_checked_at_once_reusing_it_even_with_the_early_switch_off() {
        let fresh = CheckInput {
            sign: UsageSign::FreshReading,
            ..check(false, Some(in_minutes(-1)))
        };
        assert_eq!(turn_end_check(&fresh), Some(Freshness::Recent));
        let off = CheckInput {
            threshold: None,
            ..fresh
        };
        assert_eq!(turn_end_check(&off), Some(Freshness::Recent));
        for input in [
            CheckInput {
                auto_swap: false,
                ..fresh
            },
            CheckInput {
                saved_logins: 1,
                ..fresh
            },
        ] {
            assert_eq!(turn_end_check(&input), None);
        }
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

    /// Saved logins, at most one of them the other Claude app's account.
    fn arb_logins() -> impl Strategy<Value = Vec<Candidate>> {
        let login = (
            proptest::bool::weighted(0.15),
            proptest::option::weighted(0.85, (arb_window(), arb_window())),
        );
        let logins = proptest::collection::vec(login, 2..8);
        (logins, proptest::option::of(0usize..8)).prop_map(|(logins, other_app)| {
            logins
                .into_iter()
                .enumerate()
                .map(|(i, (signed_out, usage))| Candidate {
                    key: key(&format!("acct{i}")),
                    signed_out: signed_out.then_some(SignedOutReason::Rejected),
                    usage: usage.map(|(five_hour, weekly)| Usage { five_hour, weekly }),
                    other_app: other_app == Some(i),
                })
                .collect()
        })
    }

    /// An early-switch percentage, or none.
    fn arb_threshold() -> impl Strategy<Value = Option<u8>> {
        proptest::option::of(50u8..=99)
    }

    /// The logins with room other than `current`.
    fn rivals<'a>(logins: &'a [Candidate], current: &'a AccountKey) -> impl Iterator<Item = &'a Candidate> {
        logins.iter().filter(move |l| &l.key != current && l.has_room(now()))
    }

    proptest! {
        #[test]
        fn the_choice_is_never_the_current_account(
            logins in arb_logins(),
            current in 0usize..8,
            threshold in arb_threshold(),
        ) {
            let current = &logins[current % logins.len()].key;
            if let Some(chosen) = next(&logins, Some(current), threshold, now()).unwrap() {
                prop_assert_ne!(&chosen.key, current);
            }
        }

        #[test]
        fn the_choice_always_has_room(logins in arb_logins(), current in 0usize..8, threshold in arb_threshold()) {
            let current = &logins[current % logins.len()].key;
            if let Some(chosen) = next(&logins, Some(current), threshold, now()).unwrap() {
                prop_assert!(chosen.has_room(now()));
            }
        }

        #[test]
        fn an_account_is_chosen_whenever_another_has_room(
            logins in arb_logins(),
            current in 0usize..8,
            threshold in arb_threshold(),
        ) {
            let current = &logins[current % logins.len()].key;
            let any_room = rivals(&logins, current).next().is_some();
            prop_assert_eq!(next(&logins, Some(current), threshold, now()).unwrap().is_some(), any_room);
        }

        #[test]
        fn known_usage_is_chosen_whenever_another_account_with_room_has_it(
            logins in arb_logins(),
            current in 0usize..8,
            threshold in arb_threshold(),
        ) {
            let current = &logins[current % logins.len()].key;
            if let Some(chosen) = next(&logins, Some(current), threshold, now()).unwrap()
                && chosen.usage.is_none()
            {
                prop_assert!(rivals(&logins, current).all(|l| l.usage.is_none()));
            }
        }

        #[test]
        fn an_account_at_the_early_switch_percentage_is_chosen_only_when_none_with_room_is_below(
            logins in arb_logins(),
            current in 0usize..8,
            threshold in 50u8..=99,
        ) {
            let current = &logins[current % logins.len()].key;
            let below = |l: &Candidate| l.usage.is_some_and(|u| u.peak(now()) < f64::from(threshold));
            if let Some(chosen) = next(&logins, Some(current), Some(threshold), now()).unwrap()
                && !below(chosen)
            {
                prop_assert!(!rivals(&logins, current).any(below));
            }
        }

        #[test]
        fn no_other_account_has_clearly_more_room_than_the_choice(
            logins in arb_logins(),
            current in 0usize..8,
        ) {
            // Without the early switch, every known account is in one group: only the other app's penalty
            // and a near tie on the weekly reset can pass over an account with more room.
            let current = &logins[current % logins.len()].key;
            if let Some(chosen) = next(&logins, Some(current), None, now()).unwrap()
                && let Some(chosen_usage) = chosen.usage
            {
                let chosen_peak = chosen_usage.peak(now());
                // A near tie is measured from the best account by the ranking, which counts the other app's
                // account as fuller, and only an account that isn't the other app's can be that best.
                let ranked = |l: &Candidate| {
                    l.usage
                        .map(|u| u.peak(now()) + if l.other_app { OTHER_APP_POINTS } else { 0.0 })
                };
                let best = rivals(&logins, current)
                    .filter_map(|l| ranked(l).map(|peak| (peak, l.other_app)))
                    .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                let near_tie = !chosen.other_app
                    && chosen_peak <= NEAR_TIE_MAX_PERCENT
                    && best.is_some_and(|(best, other_app)| {
                        !other_app && best <= NEAR_TIE_MAX_PERCENT && chosen_peak - best <= NEAR_TIE_POINTS
                    });
                for rival in rivals(&logins, current).filter(|l| l.usage.is_some()) {
                    let peak = rival.usage.map_or(0.0, |u| u.peak(now()));
                    if peak >= chosen_peak {
                        continue;
                    }
                    let spared = rival.other_app && peak + OTHER_APP_POINTS >= chosen_peak;
                    prop_assert!(spared || near_tie, "{rival:?} has more room than {chosen:?}");
                }
            }
        }

        #[test]
        fn the_other_apps_account_is_chosen_only_when_it_has_more_than_twenty_points_more_room(
            logins in arb_logins(),
            current in 0usize..8,
        ) {
            let current = &logins[current % logins.len()].key;
            if let Some(chosen) = next(&logins, Some(current), None, now()).unwrap()
                && chosen.other_app
                && let Some(chosen_usage) = chosen.usage
            {
                let chosen_peak = chosen_usage.peak(now());
                // Unknown usage ranks after any known usage, the other app's included.
                for usage in rivals(&logins, current).filter(|l| !l.other_app).filter_map(|l| l.usage) {
                    prop_assert!(usage.peak(now()) > chosen_peak + OTHER_APP_POINTS);
                }
            }
        }

        #[test]
        fn an_early_switch_near_the_limit_moves_to_an_account_below_the_percentage(
            logins in arb_logins(),
            current in 0usize..8,
            threshold in 50u8..=99,
        ) {
            let current = &logins[current % logins.len()];
            if let Some(early) = early(&logins, &current.key, Some(threshold), now()) {
                prop_assert_ne!(&early.to.key, &current.key);
                prop_assert!(early.to.has_room(now()));
                if early.reason == EarlyReason::NearLimit {
                    prop_assert!(early.to.usage.is_some_and(|u| u.peak(now()) < f64::from(threshold)));
                }
            }
        }

        #[test]
        fn the_first_account_back_is_out_and_signed_in(logins in arb_logins()) {
            if let Some((first, back)) = first_back(&logins, now()) {
                prop_assert!(first.signed_out.is_none());
                prop_assert!(!first.has_room(now()));
                prop_assert!(back > now());
            }
        }
    }
}
