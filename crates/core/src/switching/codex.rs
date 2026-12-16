//! Continuing a Codex thread that stopped at a usage limit, once an account becomes usable: hotswap switched,
//! a banked reset was spent, a new login has room, or an account's windows reset.

use std::path::Path;

use jiff::{SignedDuration, Timestamp};

use crate::paths::CODEX_PROGRAM;
use crate::switching::pick::Candidate;
use crate::switching::wait::AFTER_RESET;
use crate::time::shift;

/// How long after a switch a thread continues, so Codex's restarted daemon is up to run it.
const CONTINUE_DELAY: SignedDuration = SignedDuration::from_secs(10);

/// What decides whether a thread that stopped at a limit continues.
#[derive(Debug, Clone, Copy)]
pub struct ContinueInput {
    pub auto_swap: bool,
    pub last_switch: Option<Timestamp>,
    /// When an account last became usable other than by a switch: a spent reset, a new login with room, or
    /// an account's windows reset.
    pub last_usable: Option<Timestamp>,
    /// When hotswap last continued the thread.
    pub last_continued: Option<Timestamp>,
    /// A client holds the thread: it runs the thread in its own Codex process. Only whether hotswap continues
    /// the thread itself depends on it; the client's own turn ends get their verdicts as before.
    pub held: bool,
    /// The thread is a sub-agent another thread spawned. Codex refuses to continue it from outside, and its
    /// parent, continued in its place, restarts it.
    pub subagent: bool,
}

impl ContinueInput {
    /// When an account last became usable.
    fn last_room(&self) -> Option<Timestamp> {
        self.last_switch.max(self.last_usable)
    }
}

/// Whether the thread is due a continuation: auto-swap is on, the thread is no sub-agent, and an account became
/// usable since hotswap last continued the thread. So a thread that fails on the new account too is left alone
/// until the next time. Whether the active account has room is checked when the continuation goes out.
pub fn continuation_due(input: &ContinueInput) -> bool {
    input.auto_swap
        && !input.subagent
        && input
            .last_room()
            .is_some_and(|room| input.last_continued.is_none_or(|continued| room > continued))
}

/// Whether hotswap continues the thread itself, through Codex's daemon: it is due a continuation, and no client
/// holds it. A held thread runs in its client's own Codex process, which a second process continuing the same
/// thread would race, so its client continues it, on the verdict for its own turn end.
pub fn continues_itself(input: &ContinueInput) -> bool {
    !input.held && continuation_due(input)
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

/// What hotswap knows of the limit a thread stopped at.
#[derive(Debug, Clone, Copy)]
pub struct HandledLimit {
    /// When hotswap handled it.
    pub at: Timestamp,
    /// The thread ran again since, some other way than a continuation.
    pub ran_again: bool,
    /// The thread is a sub-agent, which its parent continues.
    pub subagent: bool,
}

/// Whether a thread stopped at a limit and wasn't continued since: its latest limit was handled after its last
/// continuation, it hasn't run again some other way, and it is no sub-agent, which hotswap never continues.
/// Such a thread waits for an account with room.
pub fn is_stalled(limit: &HandledLimit, last_continued: Option<Timestamp>) -> bool {
    !limit.ran_again && !limit.subagent && last_continued.is_none_or(|continued| limit.at > continued)
}

/// When to check for an account with room again while a thread is stalled: a minute past the earliest time a
/// saved account that is out is back, by its last reading, so the service has surely reset it. `None` when no
/// account's return is known and still to come.
pub fn recheck_at(logins: &[Candidate], now: Timestamp) -> Option<Timestamp> {
    logins
        .iter()
        .filter(|login| login.signed_out.is_none())
        .filter_map(|login| login.usage?.back_at(now))
        .map(|back| shift(back, AFTER_RESET))
        .filter(|&at| at > now)
        .min()
}

/// The `codex` subcommand that runs Codex's server: its background daemon, and the Codex app's own server.
pub const APP_SERVER: &str = "app-server";

/// Whether a process, by its command line, is a Codex session that keeps the account it started with
/// across a switch: the `codex` program, run as anything but its server. A switch restarts the daemon and
/// reopens the app, so those move to the new account.
pub fn keeps_its_account(args: &[String]) -> bool {
    let Some((program, rest)) = args.split_first() else {
        return false;
    };
    let is_codex = Path::new(program)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case(CODEX_PROGRAM));
    is_codex && !rest.iter().any(|arg| arg == APP_SERVER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{in_minutes, login, now, signed_out, unknown};

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn a_codex_session_keeps_its_account_and_its_server_does_not() {
        for line in [
            "codex",
            "/usr/local/bin/codex resume 0199",
            "/opt/homebrew/lib/node_modules/@openai/codex/vendor/aarch64-apple-darwin/codex/codex exec hi",
            "codex.exe",
        ] {
            assert!(keeps_its_account(&args(line)), "{line}");
        }
        for line in [
            "codex app-server --listen unix:///tmp/codex.sock --managed-daemon",
            "/Applications/ChatGPT.app/Contents/Resources/codex app-server",
            "node /usr/lib/node_modules/@openai/codex/bin/codex.js",
            "hotswap codex use work",
            "codex-helper",
            "",
        ] {
            assert!(!keeps_its_account(&args(line)), "{line}");
        }
        assert!(!keeps_its_account(&[]));
    }

    fn input(last_switch: Option<i64>, last_continued: Option<i64>) -> ContinueInput {
        ContinueInput {
            auto_swap: true,
            last_switch: last_switch.map(in_minutes),
            last_usable: None,
            last_continued: last_continued.map(in_minutes),
            held: false,
            subagent: false,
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
    fn an_account_becoming_usable_makes_a_thread_due_again_as_a_switch_does() {
        let usable = |at| ContinueInput {
            last_usable: Some(in_minutes(at)),
            ..input(Some(-30), Some(-20))
        };
        assert!(continuation_due(&usable(-1)));
        assert!(!continuation_due(&usable(-25)));
        let never_switched = ContinueInput {
            last_usable: Some(in_minutes(-1)),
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
    fn hotswap_never_continues_a_held_thread_itself_though_it_is_due() {
        let due = input(Some(-1), None);
        assert!(continues_itself(&due));
        let held = ContinueInput { held: true, ..due };
        assert!(!continues_itself(&held));
        assert!(continuation_due(&held), "its client still gets the continuation");
        assert!(continues(&held, Some(&login("a", 20.0, 0.0)), now()));
        assert!(!continues_itself(&input(Some(-5), Some(-4))));
    }

    #[test]
    fn a_subagent_thread_is_never_due_a_continuation() {
        let subagent = ContinueInput {
            subagent: true,
            ..input(Some(-1), None)
        };
        assert!(!continuation_due(&subagent));
        assert!(!continues_itself(&subagent));
        assert!(!continues(&subagent, Some(&login("a", 20.0, 0.0)), now()));
        let usable = ContinueInput {
            last_usable: Some(in_minutes(-1)),
            ..subagent
        };
        assert!(!continuation_due(&usable));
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
    fn a_continuation_waits_ten_seconds_after_a_switch_and_none_otherwise() {
        let switched = ContinueInput {
            last_switch: Some(now()),
            ..input(None, None)
        };
        assert_eq!(continue_at(&switched, now()), shift(now(), CONTINUE_DELAY));
        let later = in_minutes(1);
        assert_eq!(continue_at(&switched, later), later);
        let spent = ContinueInput {
            last_usable: Some(now()),
            ..input(None, None)
        };
        assert_eq!(continue_at(&spent, now()), now());
    }

    fn limit(minutes: i64) -> HandledLimit {
        HandledLimit {
            at: in_minutes(minutes),
            ran_again: false,
            subagent: false,
        }
    }

    #[test]
    fn a_thread_whose_limit_came_after_its_last_continuation_is_stalled() {
        assert!(is_stalled(&limit(-1), None));
        assert!(is_stalled(&limit(-1), Some(in_minutes(-5))));
        assert!(!is_stalled(&limit(-5), Some(in_minutes(-1))));
    }

    #[test]
    fn a_thread_that_ran_again_since_its_limit_is_not_stalled() {
        let ran_again = HandledLimit {
            ran_again: true,
            ..limit(-1)
        };
        assert!(!is_stalled(&ran_again, None));
    }

    #[test]
    fn a_subagent_thread_that_stopped_at_a_limit_is_not_stalled() {
        let subagent = HandledLimit {
            subagent: true,
            ..limit(-1)
        };
        assert!(!is_stalled(&subagent, None));
        assert!(!is_stalled(&subagent, Some(in_minutes(-5))));
    }

    /// A saved login whose 5-hour window is full until `minutes` from now.
    fn out_for(name: &str, minutes: i64) -> Candidate {
        Candidate {
            usage: Some(crate::usage::Usage {
                five_hour: Some(crate::testing::window(100.0, minutes)),
                weekly: None,
            }),
            ..login(name, 0.0, 0.0)
        }
    }

    #[test]
    fn the_recheck_is_a_minute_past_the_first_account_back() {
        let logins = [out_for("a", 90), out_for("b", 30), login("c", 50.0, 0.0)];
        assert_eq!(recheck_at(&logins, now()), Some(in_minutes(31)));
    }

    #[test]
    fn no_recheck_without_a_known_return_still_to_come() {
        assert_eq!(recheck_at(&[login("a", 50.0, 0.0), unknown("b")], now()), None);
        assert_eq!(recheck_at(&[signed_out(out_for("a", 30))], now()), None);
        // Past its reset, the reading no longer shows the account out, so it never makes the timer fire again.
        assert_eq!(recheck_at(&[out_for("a", -5)], now()), None);
        assert_eq!(recheck_at(&[out_for("a", 30)], in_minutes(31)), None);
    }
}
