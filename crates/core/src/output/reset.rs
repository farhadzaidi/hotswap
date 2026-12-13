//! `hotswap reset`: what a spend did, as checklist lines, and why one didn't happen, as a report with what to
//! do next.

use hotswap_protocol::accounts::{
    self as api, AccountEntry, AccountId, AfterReset, ResetKind, Resets, SpentReset, Usage,
};
use hotswap_protocol::error::{ApiError, ErrorCode, ErrorDetails};
use hotswap_protocol::reply::Outcome;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::model::App;
use crate::output::app_name;
use crate::output::checklist::{self, DETAIL_INDENT, Mark, Report, Step};
use crate::output::list::{
    Held, Holder, ResetTable, WIDTH, and_list, clears_names, kind_word, short_usage, wrap_parts,
};
use crate::output::style::{Color, Style};

/// The facts of a spend, as the result carries them.
pub(crate) struct Spent<'a> {
    pub(crate) app: api::App,
    pub(crate) account: &'a AccountEntry,
    pub(crate) reset: &'a SpentReset,
    pub(crate) cleared: &'a [String],
    pub(crate) windows_reset: Option<u32>,
    pub(crate) active: &'a AfterReset,
    pub(crate) waits_ended: u32,
    pub(crate) threads_continuing: u32,
}

impl<'a> Spent<'a> {
    /// The spend a `reset_spent` result describes; `None` for any other result.
    pub(crate) fn of(outcome: &'a Outcome) -> Option<Self> {
        match outcome {
            Outcome::ResetSpent {
                app,
                account,
                reset,
                cleared,
                windows_reset,
                active,
                waits_ended,
                threads_continuing,
            } => Some(Spent {
                app: *app,
                account,
                reset,
                cleared,
                windows_reset: *windows_reset,
                active,
                waits_ended: *waits_ended,
                threads_continuing: *threads_continuing,
            }),
            _ => None,
        }
    }
}

/// What a spend did, a line each: the spend, the account now, what the app did, and the sessions and
/// threads that carry on, then a switch that failed. Nothing to say leaves no line.
pub(crate) fn spent(spent: &Spent<'_>) -> Vec<String> {
    let name = &spent.account.name;
    let kind = kind_word(spent.reset.kind);
    let what = if spent.cleared.is_empty() {
        match spent.windows_reset {
            Some(1) => String::from(": reset 1 window"),
            Some(count) => format!(": reset {count} windows"),
            None => String::new(),
        }
    } else {
        format!(": cleared {}", and_list(&clears_names(spent.cleared, spent.reset.kind)))
    };
    let mut lines = vec![
        format!("Spent a {kind} reset on {name}{what}"),
        account_now(spent.account),
    ];
    let mut warnings = Vec::new();
    let app = app_name(spent.app);
    // The account the reset was spent on needs no line of its own when the app is on it.
    let other = |on: &AccountId| on.key != spent.account.key;
    match spent.active {
        AfterReset::Switched {
            from, to, active_out, ..
        } => lines.push(match from {
            Some(from) => {
                let was = if *active_out { "was out" } else { "was near its limit" };
                format!("Switched {app} to {}: {} {was}", to.name, from.name)
            }
            None => format!("Switched {app} to {}", to.name),
        }),
        AfterReset::Banked { on: Some(on) } if other(on) => {
            lines.push(format!(
                "Stayed on {}, which has room; {name} is ready when needed",
                on.name
            ));
        }
        AfterReset::Banked { on: None } => lines.push(format!("{name} is ready when needed")),
        AfterReset::AutoSwapOff { on: Some(on) } if other(on) => {
            lines.push(format!("Stayed on {}: auto-swap is off", on.name));
        }
        AfterReset::StayedOut { on } => warnings.push(match on {
            Some(on) => format!("Stayed on {}, which is out: no other account has room", on.name),
            None => String::from("No other account has room"),
        }),
        AfterReset::SwitchFailed { to, message, .. } => {
            warnings.push(format!("Couldn't switch {app} to {}: {message}", to.name));
        }
        AfterReset::Banked { .. } | AfterReset::AutoSwapOff { .. } | AfterReset::AlreadyOn | AfterReset::Other => {}
    }
    if spent.waits_ended > 0 {
        lines.push(format!(
            "Waking {} that waited at the usage limit",
            count(spent.waits_ended, "session")
        ));
    }
    if spent.threads_continuing > 0 {
        lines.push(format!(
            "Continuing {} that stopped at the usage limit",
            count(spent.threads_continuing, "Codex thread")
        ));
    }
    lines
        .iter()
        .map(|line| checklist::line(Mark::Pass, line, Style::Plain))
        .chain(
            warnings
                .iter()
                .map(|line| checklist::line(Mark::Warn, line, Style::Plain)),
        )
        .collect()
}

/// The account's usage and banked resets after a spend, such as `work now: 5h 0%, 7d 40% · 2 banked resets
/// left`.
fn account_now(account: &AccountEntry) -> String {
    let (usage, resets) = match &account.usage {
        Usage::Known(usage) if !usage.windows.is_empty() => (short_usage(usage), usage.resets.as_ref()),
        Usage::Known(usage) => (String::from("usage unknown"), usage.resets.as_ref()),
        _ => (String::from("usage unknown"), None),
    };
    let left = match resets.map(|resets| resets.count) {
        Some(0) => String::from(" · no banked resets left"),
        Some(left) => format!(" · {} left", count(left, "banked reset")),
        None => String::new(),
    };
    format!("{} now: {usage}{left}", account.name)
}

/// `1 session`, `2 sessions`.
fn count(count: u32, thing: &str) -> String {
    if count == 1 {
        format!("1 {thing}")
    } else {
        format!("{count} {thing}s")
    }
}

/// What `reset <name>` ran into, as a report: the daemon's message as the headline, the account's resets
/// when the error carries them, as `reset list` shows them under their legend, and what to do next. `name` is
/// the account the command named; times are relative to `now`.
pub fn refused(error: &ApiError, name: &str, style: Style, now: Timestamp, tz: &TimeZone) -> Vec<String> {
    let mut report = Report {
        headline: error.message.clone(),
        ..Report::default()
    };
    let resets = match &error.details {
        Some(
            ErrorDetails::NoSuchReset { resets, .. }
            | ErrorDetails::ResetNotUsable {
                resets: Some(resets), ..
            },
        ) => Some(resets),
        _ => None,
    };
    if let Some(resets) = resets {
        let room = WIDTH - DETAIL_INDENT.len();
        let holder = Holder {
            lead: None,
            resets: Held::Listed(resets),
        };
        let table = ResetTable::of(&[holder], room, style, now, tz);
        let legend = wrap_parts(table.legend.iter().map(String::as_str), room);
        report.details = legend
            .iter()
            .map(|part| style.paint(part, Color::Dim))
            .chain(table.lines)
            .collect();
    }
    report.next = match (&error.code, &error.details) {
        // Another kind the account holds, and can spend now, is one command away.
        (ErrorCode::NoSuchReset | ErrorCode::ResetNotUsable, _) => {
            let asked = match &error.details {
                Some(ErrorDetails::NoSuchReset { kind, .. }) => *kind,
                _ => None,
            };
            let others = resets.map_or_else(Vec::new, |resets| other_kinds(resets, asked));
            if others.is_empty() {
                vec![Step::act("try again once a reset can be used")]
            } else {
                others
                    .into_iter()
                    .map(|kind| Step::run(format!("hotswap reset {name} {}", kind_word(kind).to_lowercase())))
                    .collect()
            }
        }
        (ErrorCode::ResetsUnknown, _) => vec![Step::act("try again in a minute")],
        // The headline says the reset may have been spent.
        (ErrorCode::ResetFailed, _) => vec![Step::act(format!(
            "check with hotswap reset list {name} before trying again"
        ))],
        (ErrorCode::AmbiguousAccount, Some(ErrorDetails::AmbiguousAccount { apps })) => apps
            .iter()
            .filter(|&&app| App::try_from(app).is_ok())
            .map(|&app| Step::run(format!("hotswap {} reset {name}", app_name(app))))
            .collect(),
        // The desktop app's resets belong to the account, which Claude Code spends.
        (ErrorCode::NotSupported, _) => vec![Step::run(format!("hotswap claude-code reset {name}"))],
        (ErrorCode::NoSuchAccount, _) => vec![Step::run("hotswap list")],
        _ => Vec::new(),
    };
    report.lines(style)
}

/// The kind a command names by the word the list shows it with, in any case: `full`, `5-hour`, `weekly`, or
/// `fable`.
pub fn kind_named(word: &str) -> Option<ResetKind> {
    [
        ResetKind::Full,
        ResetKind::FiveHour,
        ResetKind::Weekly,
        ResetKind::Fable,
    ]
    .into_iter()
    .find(|&kind| kind_word(kind).eq_ignore_ascii_case(word))
}

/// The kinds besides `asked` that hold a reset usable now, in the order the account lists them.
fn other_kinds(resets: &Resets, asked: Option<ResetKind>) -> Vec<ResetKind> {
    resets
        .kinds
        .iter()
        .filter(|group| Some(group.kind) != asked && group.kind != ResetKind::Other && group.usable_count > 0)
        .map(|group| group.kind)
        .collect()
}

#[cfg(test)]
mod tests {
    use hotswap_protocol::accounts::{Reset, ResetGroup, UnusableReason};

    use super::*;
    use crate::testing::api::{account, usage};
    use crate::testing::now;

    fn id(name: &str) -> AccountId {
        AccountId {
            key: format!("key-{name}"),
            name: name.to_owned(),
        }
    }

    fn with_left(mut account: AccountEntry, left: u32) -> AccountEntry {
        if let Usage::Known(usage) = &mut account.usage {
            usage.resets = Some(Resets {
                count: left,
                usable_count: left,
                kinds: vec![],
                next_expires_at: None,
                items: vec![],
            });
        }
        account
    }

    #[test]
    fn a_spend_says_what_it_cleared_the_account_now_and_what_the_app_did() {
        let work = with_left(account("work", usage(0.0, 40.0)), 2);
        let reset = SpentReset {
            id: "g1".into(),
            kind: ResetKind::Full,
        };
        let cleared = ["five_hour".to_owned(), "seven_day".to_owned()];
        let switched = |to: &str, active_out| AfterReset::Switched {
            from: Some(id("home")),
            to: id(to),
            active_out,
            warnings: vec![],
        };
        let lines = |active: &AfterReset| {
            spent(&Spent {
                app: api::App::ClaudeCode,
                account: &work,
                reset: &reset,
                cleared: &cleared,
                windows_reset: None,
                active,
                waits_ended: 2,
                threads_continuing: 0,
            })
        };
        assert_eq!(
            lines(&switched("work", true)),
            [
                "  ✓ Spent a full reset on work: cleared 5h and weekly",
                "  ✓ work now: 5h 0%, 7d 40% · 2 banked resets left",
                "  ✓ Switched claude-code to work: home was out",
                "  ✓ Waking 2 sessions that waited at the usage limit",
            ]
        );
        assert_eq!(
            lines(&switched("spare", false))[2],
            "  ✓ Switched claude-code to spare: home was near its limit"
        );
    }

    #[test]
    fn a_spend_with_auto_swap_off_says_the_app_stayed_unless_it_is_on_the_account() {
        let work = account("work", usage(0.0, 40.0));
        let reset = SpentReset {
            id: "g1".into(),
            kind: ResetKind::Full,
        };
        let lines = |on: &str| {
            spent(&Spent {
                app: api::App::ClaudeCode,
                account: &work,
                reset: &reset,
                cleared: &[],
                windows_reset: None,
                active: &AfterReset::AutoSwapOff { on: Some(id(on)) },
                waits_ended: 0,
                threads_continuing: 0,
            })
        };
        assert_eq!(lines("home")[2], "  ✓ Stayed on home: auto-swap is off");
        assert_eq!(lines("work").len(), 2);
    }

    #[test]
    fn a_spend_that_leaves_the_app_says_the_account_is_ready_and_counts_the_threads() {
        let work = account(
            "work",
            Usage::Unknown {
                rate_limited_until: None,
            },
        );
        let reset = SpentReset {
            id: "c1".into(),
            kind: ResetKind::Full,
        };
        let banked = AfterReset::Banked { on: Some(id("home")) };
        let lines = |active, threads_continuing| {
            spent(&Spent {
                app: api::App::Codex,
                account: &work,
                reset: &reset,
                cleared: &[],
                windows_reset: Some(2),
                active,
                waits_ended: 0,
                threads_continuing,
            })
        };
        assert_eq!(
            lines(&banked, 1),
            [
                "  ✓ Spent a full reset on work: reset 2 windows",
                "  ✓ work now: usage unknown",
                "  ✓ Stayed on home, which has room; work is ready when needed",
                "  ✓ Continuing 1 Codex thread that stopped at the usage limit",
            ]
        );
        assert_eq!(lines(&AfterReset::AlreadyOn, 0).len(), 2);
        let failed = AfterReset::SwitchFailed {
            on: Some(id("home")),
            to: id("work"),
            message: "The Codex app did not quit. Quit it yourself and try again.".into(),
        };
        assert_eq!(
            lines(&failed, 0)[2],
            "  ! Couldn't switch codex to work: The Codex app did not quit. Quit it yourself and try again."
        );
        let out = AfterReset::StayedOut { on: Some(id("home")) };
        assert_eq!(
            lines(&out, 0)[2],
            "  ! Stayed on home, which is out: no other account has room"
        );
    }

    fn fable_only() -> Resets {
        Resets {
            count: 3,
            usable_count: 3,
            kinds: vec![ResetGroup {
                kind: ResetKind::Fable,
                count: 3,
                usable_count: 3,
                reasons: vec![],
                usable_at: None,
            }],
            next_expires_at: None,
            items: vec![Reset {
                id: "g_fable".into(),
                kind: ResetKind::Fable,
                label: None,
                clears: vec!["five_hour".into(), "seven_day_overage_included".into()],
                count: 3,
                expires_at: Some("2026-12-10T22:00:00Z".parse::<jiff::Timestamp>().unwrap().into()),
                usable: Some(true),
                reason: None,
            }],
        }
    }

    fn error(code: ErrorCode, message: &str, details: Option<ErrorDetails>) -> ApiError {
        ApiError {
            code,
            message: message.into(),
            details,
        }
    }

    fn report(error: &ApiError) -> Vec<String> {
        refused(error, "work", Style::Plain, now(), &TimeZone::UTC)
    }

    #[test]
    fn no_full_reset_lists_the_accounts_resets_and_the_command_for_another_kind() {
        let missing = error(
            ErrorCode::NoSuchReset,
            "work has no full reset",
            Some(ErrorDetails::NoSuchReset {
                kind: Some(ResetKind::Full),
                reset_id: None,
                resets: Box::new(fable_only()),
            }),
        );
        assert_eq!(
            report(&missing),
            [
                "  ✗ work has no full reset",
                "",
                "      Fable clears 5h + Fable weekly",
                "      Fable ×3   expires Dec 10",
                "",
                "    Next:  hotswap reset work fable",
            ]
        );
    }

    #[test]
    fn a_full_reset_that_cant_be_used_says_why_and_offers_only_kinds_usable_now() {
        let mut resets = fable_only();
        resets.kinds.insert(
            0,
            ResetGroup {
                kind: ResetKind::Full,
                count: 1,
                usable_count: 0,
                reasons: vec![UnusableReason::Cooldown],
                usable_at: None,
            },
        );
        let cooling = error(
            ErrorCode::ResetNotUsable,
            "work's full reset can't be used now (usable in a few minutes)",
            Some(ErrorDetails::ResetNotUsable {
                reasons: vec![UnusableReason::Cooldown],
                resets: Some(Box::new(resets.clone())),
            }),
        );
        assert_eq!(
            report(&cooling),
            [
                "  ✗ work's full reset can't be used now (usable in a few minutes)",
                "",
                "      full clears every window · Fable clears 5h + Fable weekly",
                "      full  ×1                    usable in a few minutes",
                "      Fable ×3   expires Dec 10",
                "",
                "    Next:  hotswap reset work fable",
            ]
        );
        resets.kinds[1].usable_count = 0;
        let nothing_else = error(
            ErrorCode::ResetNotUsable,
            "work's full reset can't be used now (cooldown)",
            Some(ErrorDetails::ResetNotUsable {
                reasons: vec![UnusableReason::Cooldown],
                resets: Some(Box::new(resets)),
            }),
        );
        assert_eq!(
            report(&nothing_else).last().unwrap(),
            "    Next:  try again once a reset can be used"
        );
    }

    #[test]
    fn other_refusals_say_what_to_run_or_do_next() {
        let next = |error: &ApiError| report(error).into_iter().skip(2).collect::<Vec<_>>();
        assert_eq!(
            next(&error(
                ErrorCode::AmbiguousAccount,
                "work is saved for claude-code and codex",
                Some(ErrorDetails::AmbiguousAccount {
                    apps: vec![api::App::ClaudeCode, api::App::Codex],
                }),
            )),
            [
                "    Next:  hotswap claude-code reset work",
                "           hotswap codex reset work"
            ]
        );
        assert_eq!(
            next(&error(
                ErrorCode::NotSupported,
                "claude-desktop can't spend banked resets",
                None
            )),
            ["    Next:  hotswap claude-code reset work"]
        );
        assert_eq!(
            next(&error(
                ErrorCode::ResetsUnknown,
                "Can't read work's banked resets right now",
                None
            )),
            ["    Next:  try again in a minute"]
        );
        assert_eq!(
            next(&error(
                ErrorCode::ResetFailed,
                "The request to spend work's reset failed",
                None
            )),
            ["    Next:  check with hotswap reset list work before trying again"]
        );
        assert_eq!(
            report(&error(ErrorCode::NoResets, "work has no banked resets", None)),
            ["  ✗ work has no banked resets"]
        );
    }

    #[test]
    fn a_kind_is_named_by_the_word_the_list_shows_in_any_case() {
        assert_eq!(kind_named("fable"), Some(ResetKind::Fable));
        assert_eq!(kind_named("FULL"), Some(ResetKind::Full));
        assert_eq!(kind_named("5-hour"), Some(ResetKind::FiveHour));
        assert_eq!(kind_named("Weekly"), Some(ResetKind::Weekly));
        assert_eq!(kind_named("g_41c7"), None);
        assert_eq!(kind_named("other"), None);
    }

    #[test]
    fn a_report_dims_its_commands_and_never_backticks_them() {
        let lines = refused(
            &error(
                ErrorCode::NotSupported,
                "claude-desktop can't spend banked resets",
                None,
            ),
            "work",
            Style::Color,
            now(),
            &TimeZone::UTC,
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("\x1b[38;5;245mhotswap claude-code reset work\x1b[0m"))
        );
        assert!(!lines.iter().any(|line| line.contains('`')));
    }
}
