//! The list's layout, drawn from sample snapshots, and the guard that it draws every snapshot field.

use hotswap_protocol::accounts::{
    self as api, AccountEntry, AccountId, Accounts, ActiveAccount, AppEntry, FableUsage, KnownUsage, LastSwitch,
    Period, Reset, ResetGroup, ResetKind, Resets, SetupProblem, SetupProblemCode, SignedOut, SignedOutReason,
    UnusableReason, Usage, UsageSource, Window,
};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

use super::{Style, render, render_resets};
use crate::model::App;
use crate::testing::api::{account, entry, known, time, usage};
use crate::testing::{in_minutes, now};

const DAY: i64 = 24 * 60;

/// The reading with Fable's allowance: the percentage used, resetting in `resets_in` minutes, and its
/// share of the weekly limit.
fn with_fable(usage: Usage, used_percent: f64, resets_in: i64, share: Option<f64>) -> Usage {
    match usage {
        Usage::Known(known) => Usage::Known(KnownUsage {
            fable: Some(FableUsage {
                used_percent,
                resets_at: Some(time(in_minutes(resets_in))),
                out: used_percent >= 100.0,
                share_of_weekly_percent: share,
            }),
            ..known
        }),
        other => other,
    }
}

/// The reading standing in since `minutes_ago`, rate-limited for `limited_for` more minutes if given.
fn standing_in(usage: Usage, minutes_ago: i64, limited_for: Option<i64>) -> Usage {
    match usage {
        Usage::Known(known) => Usage::Known(KnownUsage {
            read_at: time(in_minutes(-minutes_ago)),
            source: UsageSource::StandIn,
            rate_limited_until: limited_for.map(|minutes| time(in_minutes(minutes))),
            ..known
        }),
        other => other,
    }
}

/// Only a weekly window, as most Codex plans have, resetting in three days.
fn weekly(used: f64) -> Usage {
    known(&[(Period::Weekly, used, Some(3 * DAY))])
}

fn unknown() -> Usage {
    Usage::Unknown {
        rate_limited_until: None,
    }
}

/// The reading with these banked resets.
fn with_resets(usage: Usage, resets: Resets) -> Usage {
    match usage {
        Usage::Known(known) => Usage::Known(KnownUsage {
            resets: Some(resets),
            ..known
        }),
        other => other,
    }
}

/// Resets of each kind `(kind, count, usable, reasons)`, the earliest ending in `expires_in` minutes,
/// with no resets listed one by one.
fn banked(kinds: &[(ResetKind, u32, u32, &[UnusableReason])], expires_in: Option<i64>) -> Resets {
    let kinds: Vec<ResetGroup> = kinds
        .iter()
        .map(|&(kind, count, usable_count, reasons)| ResetGroup {
            kind,
            count,
            usable_count,
            reasons: reasons.to_vec(),
            usable_at: None,
        })
        .collect();
    Resets {
        count: kinds.iter().map(|group| group.count).sum(),
        usable_count: kinds.iter().map(|group| group.usable_count).sum(),
        kinds,
        next_expires_at: expires_in.map(|minutes| time(in_minutes(minutes))),
        items: vec![],
    }
}

fn reset(id: &str, kind: ResetKind, count: u32, usable: Option<bool>) -> Reset {
    Reset {
        id: id.to_owned(),
        kind,
        label: None,
        clears: vec![],
        count,
        expires_at: None,
        usable,
        reason: None,
    }
}

fn emailed(account: AccountEntry) -> AccountEntry {
    AccountEntry {
        email: Some(format!("{}@example.com", account.name)),
        ..account
    }
}

fn in_use(account: AccountEntry) -> AccountEntry {
    AccountEntry {
        in_use: true,
        ..account
    }
}

fn signed_out(name: &str, reason: SignedOutReason, message: &str) -> AccountEntry {
    AccountEntry {
        signed_out: Some(SignedOut {
            at: time(now()),
            reason,
            message: message.to_owned(),
        }),
        ..account(name, unknown())
    }
}

fn codex(accounts: Vec<AccountEntry>) -> AppEntry {
    entry(api::App::Codex, accounts)
}

fn snapshot(apps: Vec<AppEntry>) -> Accounts {
    Accounts {
        as_of: time(now()),
        apps,
    }
}

fn lines(apps: Vec<AppEntry>) -> Vec<String> {
    render(&snapshot(apps), &[], Style::Plain, &TimeZone::UTC)
}

/// The resets line of the only account listed.
fn resets_line(resets: Resets) -> String {
    let lines = lines(vec![codex(vec![account("w", with_resets(weekly(10.0), resets))])]);
    lines[4].clone()
}

fn problem(code: SetupProblemCode, message: &str) -> SetupProblem {
    SetupProblem {
        code,
        message: message.to_owned(),
    }
}

fn names_in_order(lines: &[String], names: &[&str]) -> Vec<String> {
    let mut found: Vec<(usize, String)> = names
        .iter()
        .filter_map(|name| {
            let at = lines
                .iter()
                .position(|line| line.trim_start_matches(['●', '○', ' ']).starts_with(name))?;
            Some((at, (*name).to_owned()))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, name)| name).collect()
}

fn strip_colors(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            chars.by_ref().find(|&c| c == 'm');
        } else {
            out.push(c);
        }
    }
    out
}

#[test]
fn the_agreed_layout_lines_up_every_column_across_sections() {
    let work = AccountEntry {
        expires_at: Some(time(in_minutes(3 * DAY))),
        ..emailed(in_use(account(
            "work",
            with_resets(
                usage(38.0, 7.0),
                banked(
                    &[(ResetKind::Full, 1, 1, &[]), (ResetKind::Fable, 3, 3, &[])],
                    Some(33 * DAY),
                ),
            ),
        )))
    };
    let home = emailed(account(
        "home",
        with_resets(
            known(&[
                (Period::FiveHour, 100.0, Some(90)),
                (Period::Weekly, 17.0, Some(5 * DAY)),
            ]),
            banked(
                &[(ResetKind::Fable, 3, 0, &[UnusableReason::Cooldown])],
                Some(122 * DAY),
            ),
        ),
    ));
    let code = entry(api::App::ClaudeCode, vec![work.clone(), home]);
    let desktop = entry(api::App::ClaudeDesktop, vec![in_use(work)]);
    let side = emailed(in_use(account("side", weekly(10.0))));
    let spare = AccountEntry {
        email: Some("a-very-long-address-for-spare@example.com".into()),
        ..account(
            "spare",
            with_resets(
                known(&[(Period::Weekly, 100.0, Some(3 * DAY + 60))]),
                banked(&[(ResetKind::Full, 1, 1, &[])], Some(35 * DAY)),
            ),
        )
    };
    assert_eq!(
        lines(vec![code, desktop, codex(vec![side, spare])]),
        [
            "",
            "CLAUDE   ● code  ○ desktop",
            "",
            "  ●○ work (code/desktop)             READY             5h  ████░░░░░░░░   38%  resets 1 PM",
            "     work@example.com                ! expires Nov 10  wk  ░░░░░░░░░░░░    7%  resets Tue 12 PM",
            "     ↻ 1 full · 3 Fable · next expires Dec 10",
            "",
            "",
            "     home (code)                     OUT               5h  ████████████  100%  back 1:30 PM",
            "     home@example.com                                  wk  ██░░░░░░░░░░   17%  resets Thu 12 PM",
            "     ↻ 3 Fable (usable in a few minutes) · next expires Mar 9",
            "",
            "CODEX",
            "",
            "  ●  side                            READY             wk  █░░░░░░░░░░░   10%  resets Tue 12 PM",
            "     side@example.com",
            "",
            "",
            "     spare                           OUT               wk  ████████████  100%  back Tue 1 PM",
            "     a-very-long-address-for-spare…",
            "     ↻ 1 full · expires Dec 12",
            "",
        ]
    );
}

#[test]
fn fables_allowance_is_a_third_bar_with_the_resets_beside_it_and_every_bar_lines_up() {
    let work = emailed(in_use(account(
        "work",
        with_resets(
            with_fable(usage(38.0, 7.0), 19.0, 3 * DAY, Some(50.0)),
            banked(&[(ResetKind::Fable, 1, 1, &[])], Some(33 * DAY)),
        ),
    )));
    let home = emailed(account("home", usage(0.0, 40.0)));
    let side = emailed(account("side", weekly(5.0)));
    let apps = || {
        vec![
            entry(api::App::ClaudeCode, vec![work.clone(), home.clone()]),
            codex(vec![side.clone()]),
        ]
    };
    assert_eq!(
        lines(apps()),
        [
            "",
            "CLAUDE CODE",
            "",
            "  ● work              READY             5h    ████░░░░░░░░   38%  resets 1 PM",
            "    work@example.com                    wk    ░░░░░░░░░░░░    7%  resets Tue 12 PM",
            "    ↻ 1 Fable · expires Dec 10          fable ██░░░░░░░░░░   19%  resets Tue 12 PM",
            "",
            "",
            "    home              READY             5h    ░░░░░░░░░░░░    0%  resets 1 PM",
            "    home@example.com                    wk    ████░░░░░░░░   40%  resets Tue 12 PM",
            "",
            "CODEX",
            "",
            "    side              READY             wk    ░░░░░░░░░░░░    5%  resets Tue 12 PM",
            "    side@example.com",
            "",
        ]
    );
}

#[test]
fn a_used_up_fable_allowance_says_when_it_is_back_and_one_not_started_when_it_starts() {
    let out = account("out", with_fable(weekly(10.0), 100.0, 90, None));
    let drawn = lines(vec![codex(vec![out])]);
    assert!(
        drawn[4].ends_with("fable ████████████  100%  back 1:30 PM"),
        "{drawn:?}"
    );
    let mut fresh = with_fable(weekly(10.0), 0.0, 0, None);
    if let Usage::Known(KnownUsage { fable: Some(fable), .. }) = &mut fresh {
        fable.resets_at = None;
    }
    let drawn = lines(vec![codex(vec![account("fresh", fresh)])]);
    assert!(
        drawn[4].ends_with("fable ░░░░░░░░░░░░    0%  starts on first use"),
        "{drawn:?}"
    );
}

#[test]
fn a_reading_that_stands_in_shows_as_plain_bars_like_a_fresh_one() {
    let resets = || banked(&[(ResetKind::Full, 1, 1, &[])], None);
    let fresh = lines(vec![codex(vec![account(
        "work",
        with_resets(usage(10.0, 20.0), resets()),
    )])]);
    for (minutes_ago, limited_for) in [(9, Some(5)), (2, None)] {
        let standing = account(
            "work",
            with_resets(standing_in(usage(10.0, 20.0), minutes_ago, limited_for), resets()),
        );
        assert_eq!(lines(vec![codex(vec![standing])]), fresh);
    }
}

#[test]
fn usage_unknown_says_until_when_the_service_asked_hotswap_not_to_call() {
    let limited = account(
        "limited",
        Usage::Unknown {
            rate_limited_until: Some(time(in_minutes(5))),
        },
    );
    assert_eq!(
        lines(vec![codex(vec![limited])])[3],
        "    limited                    usage unknown (usage checks rate-limited until 12:05 PM)"
    );
}

#[test]
fn an_account_without_a_five_hour_window_shows_its_weekly_bar_first() {
    let lines = lines(vec![codex(vec![emailed(account("w", weekly(51.0)))])]);
    assert_eq!(
        lines[3],
        "    w              READY             wk  ██████░░░░░░   51%  resets Tue 12 PM"
    );
    assert_eq!(lines[4], "    w@example.com");
}

#[test]
fn a_window_with_no_reset_time_starts_at_the_next_message() {
    let fresh = account(
        "work",
        known(&[(Period::FiveHour, 0.0, None), (Period::Weekly, 0.0, None)]),
    );
    let lines = lines(vec![codex(vec![fresh])]);
    assert_eq!(
        lines[3..5],
        [
            "    work  READY             5h  ░░░░░░░░░░░░    0%  starts on first use",
            "                            wk  ░░░░░░░░░░░░    0%  starts on first use",
        ]
    );
}

#[test]
fn bars_fill_a_twelfth_for_each_full_twelfth_used() {
    let lines = lines(vec![codex(vec![account("work", usage(16.6, 16.7))])]);
    assert!(lines[3].contains("  █░░░░░░░░░░░ "), "{lines:?}");
    assert!(lines[4].contains("  ██░░░░░░░░░░ "), "{lines:?}");
}

#[test]
fn rows_without_a_reading_say_why() {
    let lines = lines(vec![codex(vec![
        account("a", unknown()),
        signed_out("b", SignedOutReason::Expired, "login expired"),
        signed_out("c", SignedOutReason::LoggedOut, "signed out"),
    ])]);
    assert_eq!(
        lines,
        [
            "",
            "CODEX",
            "",
            "  ! login expired: b · sign in again with hotswap codex login",
            "  ! signed out: c · sign in again with hotswap codex login",
            "",
            "    a                    usage unknown",
            "",
            "",
            "    b",
            "       login expired",
            "",
            "",
            "    c                    signed out",
            "",
        ]
    );
}

#[test]
fn an_expired_login_is_red_in_the_status_column_naming_the_app_when_only_one_app_has_it() {
    let past = Some(time(in_minutes(-60)));
    let work = |expires_at| AccountEntry {
        expires_at,
        ..emailed(account("work", usage(10.0, 5.0)))
    };
    let code = entry(api::App::ClaudeCode, vec![work(past)]);
    let desktop = entry(api::App::ClaudeDesktop, vec![work(None)]);
    assert_eq!(
        lines(vec![code, desktop]),
        [
            "",
            "CLAUDE   ● code  ○ desktop",
            "",
            "  ! code: login expired: work · sign in again with hotswap claude-code login",
            "",
            "    work (code/desktop)  READY                 5h  █░░░░░░░░░░░   10%  resets 1 PM",
            "    work@example.com     login expired (code)  wk  ░░░░░░░░░░░░    5%  resets Tue 12 PM",
            "",
        ]
    );
    let colored = render(
        &snapshot(vec![entry(api::App::Codex, vec![work(past)])]),
        &[],
        Style::Color,
        &TimeZone::UTC,
    );
    assert!(
        colored
            .iter()
            .any(|line| line.contains("\x1b[38;5;203mlogin expired\x1b[0m")),
        "{colored:?}"
    );
}

#[test]
fn a_note_too_wide_for_the_list_goes_on_at_its_next_part() {
    let names = ["first-account", "second-account", "third-account", "fourth-account"];
    let expired = names
        .iter()
        .map(|name| signed_out(name, SignedOutReason::Expired, "login expired"))
        .collect();
    let drawn = lines(vec![codex(expired)]);
    assert_eq!(
        drawn[3..5],
        [
            "  ! login expired: first-account, second-account, third-account, fourth-account",
            "    sign in again with hotswap codex login",
        ]
    );
}

#[test]
fn a_signed_out_mark_wins_over_a_reading_and_its_resets() {
    let marked = AccountEntry {
        usage: with_resets(usage(10.0, 10.0), banked(&[(ResetKind::Full, 1, 1, &[])], None)),
        ..signed_out("work", SignedOutReason::Rejected, "signed out")
    };
    assert_eq!(
        lines(vec![codex(vec![marked])])[3..],
        [
            "  ! signed out: work · sign in again with hotswap codex login",
            "",
            "    work                    signed out",
            ""
        ]
    );
}

#[test]
fn rows_go_in_use_then_ready_low_out_and_unknown() {
    let rows = vec![
        account("unknown", unknown()),
        account("outlate", known(&[(Period::FiveHour, 100.0, Some(120))])),
        account("low", usage(85.0, 0.0)),
        account("outsoon", known(&[(Period::FiveHour, 100.0, Some(30))])),
        account("busy", usage(60.0, 0.0)),
        account("idle", usage(10.0, 5.0)),
        in_use(account("active", usage(100.0, 0.0))),
    ];
    let lines = lines(vec![codex(rows)]);
    assert_eq!(
        names_in_order(
            &lines,
            &["active", "idle", "busy", "low", "outsoon", "outlate", "unknown"]
        ),
        ["active", "idle", "busy", "low", "outsoon", "outlate", "unknown"]
    );
}

#[test]
fn the_claude_apps_share_a_section_with_both_apps_marks_and_tags() {
    let code = entry(
        api::App::ClaudeCode,
        vec![
            account("work", usage(10.0, 10.0)),
            in_use(account("home", usage(20.0, 10.0))),
        ],
    );
    let desktop = entry(
        api::App::ClaudeDesktop,
        vec![in_use(account("work", usage(10.0, 10.0)))],
    );
    let lines = lines(vec![code, desktop]);
    assert_eq!(lines[1], "CLAUDE   ● code  ○ desktop");
    assert!(lines[3].starts_with("  ○ work (code/desktop)  "), "{lines:?}");
    assert!(lines[7].starts_with("  ● home (code)          "), "{lines:?}");
}

#[test]
fn a_single_claude_app_section_uses_the_app_title() {
    assert_eq!(lines(vec![entry(api::App::ClaudeCode, vec![])])[1], "CLAUDE CODE");
    assert_eq!(lines(vec![entry(api::App::ClaudeDesktop, vec![])])[1], "CLAUDE DESKTOP");
}

#[test]
fn sections_are_separated_by_one_blank_line_and_accounts_by_two() {
    let lines = lines(vec![
        entry(
            api::App::ClaudeCode,
            vec![account("a", unknown()), account("b", unknown())],
        ),
        codex(vec![account("c", unknown())]),
    ]);
    assert_eq!(
        lines,
        [
            "",
            "CLAUDE CODE",
            "",
            "    a                    usage unknown",
            "",
            "",
            "    b                    usage unknown",
            "",
            "CODEX",
            "",
            "    c                    usage unknown",
            "",
        ]
    );
}

#[test]
fn the_other_claude_apps_reading_shows_when_its_status_differs() {
    let code = entry(
        api::App::ClaudeCode,
        vec![account("work", usage(10.0, 20.0)), account("same", usage(10.0, 20.0))],
    );
    let desktop = entry(
        api::App::ClaudeDesktop,
        vec![account("work", usage(81.0, 20.0)), account("same", usage(30.0, 20.0))],
    );
    let lines = lines(vec![code, desktop]);
    assert!(lines[5].ends_with("desktop: LOW (5h 81%, 7d 20%)"), "{lines:?}");
    assert!(!lines.iter().skip(6).any(|l| l.contains("desktop:")));
}

#[test]
fn a_login_expiring_within_a_week_warns_in_the_status_column() {
    let work = AccountEntry {
        expires_at: Some(time(in_minutes(3 * DAY))),
        ..account("work", usage(10.0, 10.0))
    };
    let later = AccountEntry {
        expires_at: Some(time(in_minutes(8 * DAY))),
        ..account("later", usage(20.0, 10.0))
    };
    let lines = lines(vec![codex(vec![work, later])]);
    assert!(lines[4].starts_with("           ! expires Nov 10  wk  "), "{lines:?}");
    assert!(!lines[8].contains("expires"), "{lines:?}");
}

#[test]
fn a_long_email_is_cut() {
    let work = AccountEntry {
        email: Some("exactly-thirty-characters@x.io".into()),
        ..account("a", unknown())
    };
    let long = AccountEntry {
        email: Some("thirty-one-characters-long@x.io".into()),
        ..account("b", unknown())
    };
    let lines = lines(vec![codex(vec![work, long])]);
    assert_eq!(lines[4], "    exactly-thirty-characters@x.io");
    assert_eq!(lines[8], "    thirty-one-characters-long@x.…");
}

#[test]
fn a_kind_of_reset_that_is_all_usable_shows_its_count() {
    assert_eq!(
        resets_line(banked(
            &[(ResetKind::Full, 1, 1, &[]), (ResetKind::Fable, 3, 3, &[])],
            Some(33 * DAY)
        )),
        "    ↻ 1 full · 3 Fable · next expires Dec 10"
    );
}

#[test]
fn one_reset_says_when_it_expires() {
    assert_eq!(
        resets_line(banked(&[(ResetKind::Full, 1, 1, &[])], Some(35 * DAY))),
        "    ↻ 1 full · expires Dec 12"
    );
}

#[test]
fn resets_with_no_end_say_nothing_about_expiry() {
    assert_eq!(
        resets_line(banked(
            &[(ResetKind::FiveHour, 2, 2, &[]), (ResetKind::Weekly, 1, 1, &[])],
            None
        )),
        "    ↻ 2 5-hour · 1 weekly"
    );
}

#[test]
fn a_kind_with_no_usable_reset_says_when_it_becomes_usable() {
    for (reason, expected) in [
        (UnusableReason::Cooldown, "    ↻ 3 Fable (usable in a few minutes)"),
        (
            UnusableReason::BlockedWeekly,
            "    ↻ 3 Fable (usable after the weekly reset)",
        ),
        (UnusableReason::NeedsLimit, "    ↻ 3 Fable (usable at a limit)"),
        (
            UnusableReason::NotApplicable,
            "    ↻ 3 Fable (Codex: not applicable now)",
        ),
        (UnusableReason::NotUsableNow, "    ↻ 3 Fable (not usable now)"),
    ] {
        assert_eq!(
            resets_line(banked(&[(ResetKind::Fable, 3, 0, &[reason])], None)),
            expected
        );
    }
}

#[test]
fn a_kind_with_some_usable_resets_shows_the_usable_count_then_the_rest() {
    let mut held_weekly = banked(&[(ResetKind::Fable, 2, 1, &[UnusableReason::BlockedWeekly])], None);
    held_weekly.kinds[0].usable_at = Some(time(in_minutes(26 * 60)));
    assert_eq!(resets_line(held_weekly), "    ↻ 1 Fable (+1 usable Sun 2 PM)");
    assert_eq!(
        resets_line(banked(
            &[(ResetKind::Full, 3, 1, &[UnusableReason::NotUsableNow])],
            None
        )),
        "    ↻ 1 full (+2 not usable now)"
    );
}

#[test]
fn a_kind_with_no_usable_reset_is_fainter_than_the_rest() {
    let resets = banked(
        &[
            (ResetKind::Full, 1, 1, &[]),
            (ResetKind::Fable, 3, 0, &[UnusableReason::Cooldown]),
        ],
        None,
    );
    let accounts = snapshot(vec![codex(vec![account("w", with_resets(weekly(10.0), resets))])]);
    let colored = render(&accounts, &[], Style::Color, &TimeZone::UTC);
    assert!(colored[4].contains("\x1b[38;5;245m1 full\x1b[0m"), "{colored:?}");
    assert!(
        colored[4].contains("\x1b[38;5;240m3 Fable (usable in a few minutes)\x1b[0m"),
        "{colored:?}"
    );
}

#[test]
fn no_resets_or_unknown_resets_leave_no_line() {
    let none = account("a", with_resets(weekly(10.0), banked(&[], None)));
    let unknown_resets = account("b", weekly(10.0));
    assert_eq!(
        lines(vec![codex(vec![none, unknown_resets])])[3..],
        [
            "    a  READY             wk  █░░░░░░░░░░░   10%  resets Tue 12 PM",
            "",
            "",
            "    b  READY             wk  █░░░░░░░░░░░   10%  resets Tue 12 PM",
            "",
        ]
    );
}

#[test]
fn notes_come_before_the_rows_in_their_set_order() {
    let code = AppEntry {
        active: ActiveAccount::None,
        last_switch: Some(LastSwitch {
            at: time(now() - SignedDuration::from_secs(12)),
            to: AccountId {
                key: "key-work".into(),
                name: "work".into(),
            },
        }),
        settling_until: Some(time(now() + SignedDuration::from_secs(53))),
        ..entry(api::App::ClaudeCode, vec![account("work", unknown())])
    };
    let desktop = AppEntry {
        chat_signed_out: true,
        ..entry(api::App::ClaudeDesktop, vec![account("work", unknown())])
    };
    assert_eq!(
        lines(vec![code, desktop])[1..8],
        [
            "CLAUDE   ● code  ○ desktop",
            "",
            "  ! code: not logged in",
            "  code: switched to work 12s ago · sessions catch up within 65s",
            "  ! desktop: chat is signed out",
            "",
            "    work (code/desktop)                    usage unknown",
        ]
    );
}

#[test]
fn a_switch_whose_settle_time_ended_has_no_note() {
    let code = AppEntry {
        last_switch: Some(LastSwitch {
            at: time(now() - SignedDuration::from_secs(60)),
            to: AccountId {
                key: "key-work".into(),
                name: "work".into(),
            },
        }),
        ..entry(api::App::ClaudeCode, vec![account("work", unknown())])
    };
    assert!(!lines(vec![code]).iter().any(|line| line.contains("switched to")));
}

#[test]
fn notes_in_a_single_app_section_need_no_app_name() {
    let codex = AppEntry {
        active: ActiveAccount::None,
        ..codex(vec![])
    };
    assert_eq!(
        lines(vec![codex]),
        ["", "CODEX", "", "  ! not logged in", "  no saved accounts", ""]
    );
}

#[test]
fn a_setup_problem_replaces_the_apps_other_notes() {
    let code = AppEntry {
        active: ActiveAccount::None,
        ..entry(api::App::ClaudeCode, vec![account("work", unknown())])
    };
    let desktop = AppEntry {
        active: ActiveAccount::None,
        setup_problem: Some(problem(
            SetupProblemCode::NotInstalled,
            "not installed at /Applications/Claude.app",
        )),
        ..entry(api::App::ClaudeDesktop, vec![])
    };
    let codex = AppEntry {
        setup_problem: Some(problem(SetupProblemCode::Unreadable, "config.toml isn't valid TOML")),
        ..codex(vec![])
    };
    assert_eq!(
        lines(vec![code, desktop, codex]),
        [
            "",
            "CLAUDE   ● code  ○ desktop",
            "",
            "  ! code: not logged in",
            "  ! claude-desktop: not installed at /Applications/Claude.app",
            "",
            "    work (code)                    usage unknown",
            "",
            "CODEX",
            "",
            "  ! config.toml isn't valid TOML",
            "",
        ]
    );
}

#[test]
fn a_desktop_app_this_os_cant_have_leaves_claude_code_alone_with_one_line_about_it() {
    let code = AppEntry {
        active: ActiveAccount::None,
        ..entry(api::App::ClaudeCode, vec![account("work", unknown())])
    };
    let desktop = AppEntry {
        active: ActiveAccount::None,
        setup_problem: Some(problem(SetupProblemCode::NotAvailable, "not available on this OS")),
        ..entry(api::App::ClaudeDesktop, vec![])
    };
    assert_eq!(
        lines(vec![code, desktop]),
        [
            "",
            "CLAUDE CODE",
            "",
            "  ! not logged in",
            "  ! claude-desktop: not available on this OS",
            "",
            "    work                    usage unknown",
            "",
        ]
    );
}

#[test]
fn the_desktop_app_named_alone_heads_its_section_even_where_this_os_cant_have_it() {
    let desktop = AppEntry {
        active: ActiveAccount::None,
        setup_problem: Some(problem(SetupProblemCode::NotAvailable, "not available on this OS")),
        ..entry(api::App::ClaudeDesktop, vec![])
    };
    assert_eq!(
        lines(vec![desktop]),
        [
            "",
            "CLAUDE DESKTOP",
            "",
            "  ! claude-desktop: not available on this OS",
            ""
        ]
    );
}

#[test]
fn codex_without_its_command_says_it_isnt_installed_instead_of_not_logged_in() {
    let codex = AppEntry {
        active: ActiveAccount::None,
        // A setup problem that can be fixed is moot while the app isn't there.
        setup_problem: Some(problem(
            SetupProblemCode::Keyring,
            "CODEX_HOME stores logins in the keyring",
        )),
        ..codex(vec![])
    };
    assert_eq!(
        render(&snapshot(vec![codex]), &[App::Codex], Style::Plain, &TimeZone::UTC),
        [
            "",
            "CODEX",
            "",
            "  ! codex isn't installed (no codex command on your PATH)",
            "",
        ]
    );
}

#[test]
fn claude_code_without_the_claude_command_says_it_isnt_installed_beside_the_desktop_apps_notes() {
    let code = AppEntry {
        active: ActiveAccount::None,
        ..entry(api::App::ClaudeCode, vec![account("work", unknown())])
    };
    let desktop = AppEntry {
        active: ActiveAccount::None,
        ..entry(api::App::ClaudeDesktop, vec![account("work", unknown())])
    };
    assert_eq!(
        render(
            &snapshot(vec![code, desktop]),
            &[App::ClaudeCode],
            Style::Plain,
            &TimeZone::UTC
        )[1..6],
        [
            "CLAUDE   ● code  ○ desktop",
            "",
            "  ! claude-code isn't installed (no claude command on your PATH)",
            "  ! desktop: not logged in",
            "",
        ]
    );
}

#[test]
fn apps_windows_and_kinds_a_newer_daemon_adds_are_skipped_or_named_plainly() {
    let newer = entry(api::App::Other, vec![account("x", usage(1.0, 1.0))]);
    let work = account(
        "work",
        with_resets(
            known(&[(Period::FiveHour, 10.0, Some(60)), (Period::Other, 50.0, Some(60))]),
            banked(&[(ResetKind::Other, 2, 2, &[])], None),
        ),
    );
    let lines = lines(vec![newer, codex(vec![work])]);
    assert_eq!(lines[1], "CODEX");
    assert_eq!(lines.len(), 6, "{lines:?}");
    assert_eq!(lines[4], "    ↻ 2 other");
    assert!(!lines.iter().any(|line| line.contains("x ")), "{lines:?}");
}

#[test]
fn colors_use_the_fixed_palette_and_keep_columns_aligned() {
    let accounts = snapshot(vec![codex(vec![
        account("work", usage(85.0, 10.0)),
        account("home", usage(10.0, 10.0)),
    ])]);
    let colored = render(&accounts, &[], Style::Color, &TimeZone::UTC);
    let plain = render(&accounts, &[], Style::Plain, &TimeZone::UTC);
    assert!(colored.iter().any(|l| l.contains("\x1b[38;5;221mLOW\x1b[0m")));
    assert!(colored.iter().any(|l| l.contains("\x1b[38;5;77mREADY\x1b[0m")));
    assert!(colored.iter().any(|l| l.contains("\x1b[38;5;238m░")));
    assert_eq!(colored.iter().map(|line| strip_colors(line)).collect::<Vec<_>>(), plain);
}

#[test]
fn a_resets_line_too_wide_to_sit_beside_the_fable_bar_gets_a_line_of_its_own() {
    let resets = banked(
        &[(ResetKind::Full, 1, 1, &[]), (ResetKind::Fable, 3, 3, &[])],
        Some(33 * DAY),
    );
    let narrow = account(
        "w",
        with_resets(with_fable(usage(10.0, 10.0), 5.0, 3 * DAY, None), resets),
    );
    assert_eq!(
        lines(vec![entry(api::App::ClaudeCode, vec![narrow])])[3..],
        [
            "    w  READY             5h    █░░░░░░░░░░░   10%  resets 1 PM",
            "                         wk    █░░░░░░░░░░░   10%  resets Tue 12 PM",
            "                         fable ░░░░░░░░░░░░    5%  resets Tue 12 PM",
            "    ↻ 1 full · 3 Fable · next expires Dec 10",
            "",
        ]
    );
}

#[test]
fn every_line_with_a_reset_time_fits_in_100_columns_at_its_widest() {
    // Times half past the hour a week out read longest, as `resets Sat 12:30 PM`.
    let late = |percent: f64| Window {
        period: Period::Weekly,
        used_percent: percent,
        resets_at: Some(time(in_minutes(7 * DAY + 30))),
        out: percent >= 100.0,
    };
    let mut widest = known(&[(Period::FiveHour, 100.0, Some(30))]);
    if let Usage::Known(known) = &mut widest {
        known.windows.push(late(40.0));
    }
    let widest = with_fable(widest, 19.0, 7 * DAY + 30, Some(50.0));
    let work = AccountEntry {
        email: Some("exactly-thirty-characters@x.io".into()),
        expires_at: Some(time(in_minutes(3 * DAY))),
        ..in_use(account(
            "work",
            with_resets(
                widest,
                banked(
                    &[
                        (ResetKind::Full, 1, 1, &[]),
                        (ResetKind::Fable, 3, 0, &[UnusableReason::Cooldown]),
                    ],
                    Some(33 * DAY),
                ),
            ),
        ))
    };
    // A login that expired, with windows that haven't started, has the widest status and the longest words.
    let mut idle = with_fable(
        known(&[(Period::FiveHour, 0.0, None), (Period::Weekly, 0.0, None)]),
        0.0,
        0,
        None,
    );
    if let Usage::Known(KnownUsage { fable: Some(fable), .. }) = &mut idle {
        fable.resets_at = None;
    }
    let lapsed = AccountEntry {
        email: Some("thirty-characters-for-lapsed@x".into()),
        expires_at: Some(time(in_minutes(-60))),
        ..account("lapsed", idle)
    };
    let code = entry(api::App::ClaudeCode, vec![work.clone(), lapsed.clone()]);
    let desktop = entry(api::App::ClaudeDesktop, vec![work, lapsed]);
    let drawn = lines(vec![code, desktop]);
    let windowed: Vec<&String> = drawn
        .iter()
        .filter(|line| {
            ["resets ", "back ", "starts on first use"]
                .iter()
                .any(|text| line.contains(text))
        })
        .collect();
    assert_eq!(windowed.len(), 6, "{drawn:?}");
    assert!(drawn.iter().any(|line| line.contains("login expired  ")), "{drawn:?}");
    for line in &windowed {
        assert!(line.chars().count() <= 100, "{} columns: {line}", line.chars().count());
    }
    assert!(
        windowed.iter().any(|line| line.chars().count() == 100),
        "the widest case reaches 100 columns: {drawn:?}"
    );
}

/// A kind of reset: `(kind, count, usable, reasons, clears, days until it expires)`.
type Kind<'a> = (ResetKind, u32, u32, &'a [UnusableReason], &'a [&'a str], Option<i64>);

/// Resets of each kind, listed one by one.
fn listed(kinds: &[Kind<'_>]) -> Resets {
    let mut resets = banked(
        &kinds
            .iter()
            .map(|&(kind, count, usable, reasons, ..)| (kind, count, usable, reasons))
            .collect::<Vec<_>>(),
        None,
    );
    resets.items = kinds
        .iter()
        .map(|&(kind, count, _, _, clears, expires_in)| Reset {
            clears: clears.iter().map(|&window| window.to_owned()).collect(),
            expires_at: expires_in.map(|days| time(in_minutes(days * DAY))),
            ..reset("r", kind, count, None)
        })
        .collect();
    resets
}

fn with_plan(usage: Usage, name: &str) -> Usage {
    match usage {
        Usage::Known(known) => Usage::Known(KnownUsage {
            plan: Some(api::Plan {
                id: name.to_lowercase(),
                name: Some(name.to_owned()),
            }),
            ..known
        }),
        other => other,
    }
}

fn resets_view(apps: Vec<AppEntry>, name: Option<&str>) -> Result<Vec<String>, Vec<String>> {
    render_resets(&snapshot(apps), name, Style::Plain, &TimeZone::UTC)
}

/// Two Claude accounts with resets, one without, and a Codex account with credits and a plan.
fn accounts_with_resets() -> Vec<AppEntry> {
    let work = in_use(account(
        "work",
        with_resets(
            usage(10.0, 10.0),
            listed(&[
                (ResetKind::Full, 1, 1, &[], &["five_hour", "seven_day"], Some(35)),
                (
                    ResetKind::Fable,
                    3,
                    0,
                    &[UnusableReason::Cooldown],
                    &["five_hour", "seven_day_overage_included"],
                    Some(33),
                ),
            ]),
        ),
    ));
    let none = account("none", with_resets(usage(10.0, 10.0), listed(&[])));
    let unread = account("unread", usage(10.0, 10.0));
    let side = account(
        "side",
        with_plan(
            with_resets(
                weekly(10.0),
                listed(&[(ResetKind::Full, 2, 1, &[UnusableReason::NotUsableNow], &[], None)]),
            ),
            "Pro",
        ),
    );
    vec![entry(api::App::ClaudeCode, vec![work, none, unread]), codex(vec![side])]
}

#[test]
fn reset_list_shows_each_kind_a_line_with_the_plan_after_the_name_and_leaves_out_accounts_without_resets() {
    assert_eq!(
        resets_view(accounts_with_resets(), None).unwrap(),
        [
            "",
            "CLAUDE CODE   full clears 5h + weekly · Fable clears 5h + Fable weekly",
            "",
            "  work   full  ×1   expires Dec 12",
            "         Fable ×3   expires Dec 10   usable in a few minutes",
            "",
            "CODEX   full clears every window",
            "",
            "  side · Pro   full ×2   1 not usable now",
            "",
        ]
    );
}

#[test]
fn reset_list_dims_the_plan_and_the_legend_and_marks_only_what_cant_be_used() {
    let colored = render_resets(&snapshot(accounts_with_resets()), None, Style::Color, &TimeZone::UTC).unwrap();
    assert!(colored[8].contains("side\x1b[38;5;245m · Pro\x1b[0m"), "{colored:?}");
    assert!(
        colored[4].contains("\x1b[38;5;221musable in a few minutes\x1b[0m"),
        "{colored:?}"
    );
    assert_eq!(
        colored[1],
        "CLAUDE CODE   \x1b[38;5;245mfull clears 5h + weekly · Fable clears 5h + Fable weekly\x1b[0m"
    );
    assert!(
        !colored.iter().any(|line| line.contains("pro")),
        "never the service's id: {colored:?}"
    );
}

#[test]
fn a_codex_credit_count_without_its_list_shows_as_banked_with_details_unavailable() {
    let mut counted = weekly(10.0);
    if let Usage::Known(usage) = &mut counted {
        usage.unlisted_resets = Some(2);
    }
    let apps = || vec![codex(vec![account("cody", counted.clone())])];
    assert_eq!(lines(apps())[4], "    ↻ 2 resets");
    let view = ["", "CODEX", "", "  cody   banked ×2   details unavailable", ""];
    assert_eq!(resets_view(apps(), None).unwrap(), view);
    assert_eq!(resets_view(apps(), Some("cody")).unwrap(), view);
}

#[test]
fn reset_list_hides_a_plan_without_a_short_name() {
    let mut side = account(
        "side",
        with_resets(weekly(10.0), listed(&[(ResetKind::Full, 1, 1, &[], &[], None)])),
    );
    if let Usage::Known(usage) = &mut side.usage {
        usage.plan = Some(api::Plan {
            id: "enterprise_some_new_tier".into(),
            name: None,
        });
    }
    assert_eq!(
        resets_view(vec![codex(vec![side])], None).unwrap()[3],
        "  side   full ×1"
    );
}

#[test]
fn reset_list_wraps_the_legend_and_a_long_status_to_stay_within_100_columns() {
    let name = "a-rather-long-account-name-for-testing";
    let resets = listed(&[
        (
            ResetKind::Full,
            1,
            1,
            &[],
            &["five_hour", "seven_day", "seven_day_opus", "seven_day_sonnet"],
            Some(35),
        ),
        (
            ResetKind::FiveHour,
            2,
            0,
            &[UnusableReason::NeedsLimit],
            &["five_hour"],
            Some(35),
        ),
        (
            ResetKind::Weekly,
            1,
            0,
            &[UnusableReason::BlockedWeekly],
            &["seven_day", "seven_day_sonnet"],
            Some(35),
        ),
        (
            ResetKind::Fable,
            3,
            0,
            &[UnusableReason::Cooldown],
            &["five_hour", "seven_day_overage_included"],
            Some(33),
        ),
    ]);
    let long = account(name, with_plan(with_resets(usage(10.0, 10.0), resets), "Enterprise"));
    let drawn = resets_view(vec![entry(api::App::ClaudeCode, vec![long])], None).unwrap();
    assert_eq!(
        drawn,
        [
            "",
            "CLAUDE CODE   full clears 5h + weekly + Opus weekly + Sonnet weekly · Fable clears 5h + Fable weekly",
            "              5-hour clears 5h · weekly clears weekly + Sonnet weekly",
            "",
            "  a-rather-long-account-name-for-testing · Enterprise   full   ×1   expires Dec 12",
            "                                                        5-hour ×2   expires Dec 12",
            "                                                        usable at a limit",
            "                                                        weekly ×1   expires Dec 12",
            "                                                        usable after the weekly reset",
            "                                                        Fable  ×3   expires Dec 10",
            "                                                        usable in a few minutes",
            "",
        ]
    );
    for line in &drawn {
        assert!(line.chars().count() <= 100, "{} columns: {line}", line.chars().count());
    }
}

#[test]
fn reset_list_for_one_name_shows_only_that_account_or_says_it_has_none() {
    assert_eq!(
        resets_view(accounts_with_resets(), Some("side")).unwrap()[1..3],
        ["CODEX   full clears every window", ""]
    );
    assert_eq!(
        resets_view(accounts_with_resets(), Some("none")),
        Ok(vec![String::from("none has no banked resets.")])
    );
    assert_eq!(
        resets_view(vec![codex(vec![])], None),
        Ok(vec![String::from("No banked resets.")])
    );
}

#[test]
fn reset_list_for_a_name_no_app_has_is_a_report() {
    assert_eq!(
        resets_view(accounts_with_resets(), Some("nobody")),
        Err(vec![
            String::from("  ✗ No saved account is named nobody"),
            String::new(),
            String::from("    Next:  hotswap list"),
        ])
    );
}

#[test]
fn reset_list_shows_no_resets_for_a_signed_out_account() {
    let marked = AccountEntry {
        usage: with_resets(usage(10.0, 10.0), listed(&[(ResetKind::Full, 1, 1, &[], &[], None)])),
        ..signed_out("work", SignedOutReason::Rejected, "signed out")
    };
    assert_eq!(
        resets_view(vec![codex(vec![marked])], None),
        Ok(vec![String::from("No banked resets.")])
    );
}

mod parity;
