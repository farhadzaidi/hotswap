//! Continuing a Codex thread that stopped at a usage limit, once hotswap has switched to an account with
//! room, or a banked reset gave the active account room.

use jiff::{SignedDuration, Timestamp};

use crate::switching::pick::Candidate;
use crate::time::shift;

/// How long after a switch a thread continues, so Codex's restarted daemon is up to run it.
const CONTINUE_DELAY: SignedDuration = SignedDuration::from_secs(10);

/// What decides whether a thread that stopped at a limit continues.
#[derive(Debug, Clone, Copy)]
pub struct ContinueInput {
    pub auto_swap: bool,
    pub last_switch: Option<Timestamp>,
    /// When a banked reset was last spent on the app's account.
    pub last_reset: Option<Timestamp>,
    /// When hotswap last continued the thread.
    pub last_continued: Option<Timestamp>,
}

impl ContinueInput {
    /// When the active account last got room through hotswap: a switch, or a spent reset.
    fn last_room(&self) -> Option<Timestamp> {
        self.last_switch.max(self.last_reset)
    }
}

/// Whether the thread is due a continuation: auto-swap is on, and hotswap has switched, or a reset was spent,
/// since it last continued the thread. So a thread that fails on the new account too is left alone until the
/// next one. Whether the active account has room is checked when the continuation goes out.
pub fn continuation_due(input: &ContinueInput) -> bool {
    input.auto_swap
        && input
            .last_room()
            .is_some_and(|room| input.last_continued.is_none_or(|continued| room > continued))
}

/// Whether a due continuation goes out: the active account has room. `active` is `None` when it can't be
/// identified. Nothing goes out while every account is out.
pub fn continues(input: &ContinueInput, active: Option<&Candidate>, now: Timestamp) -> bool {
    continuation_due(input) && active.is_some_and(|active| active.has_room(now))
}

/// When a due continuation goes out: [`CONTINUE_DELAY`] after the last switch, which restarted Codex's
/// daemon, or now once that has passed. A spent reset restarts nothing, so it adds no delay.
pub fn continue_at(input: &ContinueInput, now: Timestamp) -> Timestamp {
    input
        .last_switch
        .map_or(now, |switch| now.max(shift(switch, CONTINUE_DELAY)))
}

/// Whether a thread stopped at a limit and wasn't continued since: its latest limit was handled after its last
/// continuation. Such a thread waits for an account with room.
pub fn is_stalled(limit_handled: Timestamp, last_continued: Option<Timestamp>) -> bool {
    last_continued.is_none_or(|continued| limit_handled > continued)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{in_minutes, login, now, signed_out, unknown};

    fn input(last_switch: Option<i64>, last_continued: Option<i64>) -> ContinueInput {
        ContinueInput {
            auto_swap: true,
            last_switch: last_switch.map(in_minutes),
            last_reset: None,
            last_continued: last_continued.map(in_minutes),
        }
    }

    #[test]
    fn a_thread_is_due_after_a_switch_it_was_not_yet_continued_for() {
        assert!(continuation_due(&input(Some(-1), None)));
        assert!(continuation_due(&input(Some(-1), Some(-5))));
    }

    #[test]
    fn a_thread_continues_at_most_once_per_switch() {
        assert!(!continuation_due(&input(Some(-5), Some(-4))));
        assert!(!continuation_due(&input(Some(-5), Some(-5))));
    }

    #[test]
    fn a_spent_reset_makes_a_thread_due_again_as_a_switch_does() {
        let spent = |reset| ContinueInput {
            last_reset: Some(in_minutes(reset)),
            ..input(Some(-30), Some(-20))
        };
        assert!(continuation_due(&spent(-1)));
        assert!(!continuation_due(&spent(-25)));
        let never_switched = ContinueInput {
            last_reset: Some(in_minutes(-1)),
            ..input(None, None)
        };
        assert!(continuation_due(&never_switched));
    }

    #[test]
    fn nothing_is_due_without_a_switch_or_with_auto_swap_off() {
        assert!(!continuation_due(&input(None, None)));
        let off = ContinueInput {
            auto_swap: false,
            ..input(Some(-1), None)
        };
        assert!(!continuation_due(&off));
    }

    #[test]
    fn a_continuation_goes_out_only_while_the_active_account_has_room() {
        let due = input(Some(-1), None);
        assert!(continues(&due, Some(&login("a", 20.0, 0.0)), now()));
        assert!(continues(&due, Some(&unknown("a")), now()));
        assert!(!continues(&due, Some(&login("a", 100.0, 0.0)), now()));
        assert!(!continues(&due, Some(&signed_out(login("a", 0.0, 0.0))), now()));
        assert!(!continues(&due, None, now()));
        assert!(!continues(
            &input(Some(-5), Some(-4)),
            Some(&login("a", 0.0, 0.0)),
            now()
        ));
    }

    #[test]
    fn a_continuation_waits_ten_seconds_after_a_switch_and_none_after_a_reset() {
        let switched = ContinueInput {
            last_switch: Some(now()),
            ..input(None, None)
        };
        assert_eq!(continue_at(&switched, now()), shift(now(), CONTINUE_DELAY));
        let later = in_minutes(1);
        assert_eq!(continue_at(&switched, later), later);
        let spent = ContinueInput {
            last_reset: Some(now()),
            ..input(None, None)
        };
        assert_eq!(continue_at(&spent, now()), now());
    }

    #[test]
    fn a_thread_whose_limit_came_after_its_last_continuation_is_stalled() {
        assert!(is_stalled(in_minutes(-1), None));
        assert!(is_stalled(in_minutes(-1), Some(in_minutes(-5))));
        assert!(!is_stalled(in_minutes(-5), Some(in_minutes(-1))));
    }
}
