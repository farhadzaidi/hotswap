//! The API's results as the text a command prints.

use hotswap_protocol::accounts::{self as api, AccountEntry, AfterReset, Picked, Status, Usage, Warning};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::settings::AutoSwapSettings;
use hotswap_protocol::sign_in::SignInStep;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::model::App;
use crate::output::app_name;
use crate::output::list::short_usage;
use crate::output::messages::{self, on_off};
use crate::output::reset::{self, Spent};
use crate::time::format_time;

/// What a command prints for a result: lines for standard output, warnings for standard error, and a
/// failure to report after them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Text {
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
    pub failure: Option<String>,
}

impl Text {
    fn line(line: String) -> Self {
        Self::lines(vec![line])
    }

    fn lines(lines: Vec<String>) -> Self {
        Self {
            lines,
            ..Self::default()
        }
    }

    fn warned(lines: Vec<String>, warnings: &[Warning]) -> Self {
        Self {
            lines,
            warnings: warnings.iter().map(|warning| warning.message.clone()).collect(),
            failure: None,
        }
    }
}

/// The text for a result that a command prints as it is. The list, the settings, and the steps of a
/// sign-in have their own views, so they print nothing here. Times are local, and relative to `now`.
pub fn text(outcome: &Outcome, now: Timestamp, tz: &TimeZone) -> Text {
    match outcome {
        Outcome::Switched {
            app,
            account,
            picked,
            sessions_stay,
            warnings,
            ..
        } => {
            let switch = Switch {
                app: *app,
                account,
                picked: *picked,
                sessions_stay: *sessions_stay,
            };
            Text::warned(switched(&switch, now, tz), warnings)
        }
        Outcome::AlreadyOn { app, account } => Text::line(format!("{}: already on {}", app_name(*app), account.name)),
        Outcome::Renamed { old_name, account, .. } => Text::line(messages::renamed(old_name, &account.name)),
        Outcome::Removed { app, account } => Text::line(messages::removed(app_name(*app), &account.name)),
        Outcome::ResetSpent { active, .. } => {
            let lines = Spent::of(outcome).map(|spent| reset::spent(&spent)).unwrap_or_default();
            match active {
                AfterReset::Switched { warnings, .. } => Text {
                    lines,
                    warnings: warnings.iter().map(|warning| warning.message.clone()).collect(),
                    failure: None,
                },
                _ => Text::lines(lines),
            }
        }
        Outcome::SignInStarted {
            step: SignInStep::InApp,
            warnings,
            ..
        } => Text::warned(vec![desktop_sign_in()], warnings),
        Outcome::SignedIn {
            app,
            account,
            new_account,
            warnings,
            out,
        } => {
            let mut text = Text::warned(
                vec![messages::signed_in(app_name(*app), &account.name, *new_account)],
                warnings,
            );
            if let Some(out) = out {
                text.lines.push(out.message.clone());
            }
            text
        }
        Outcome::SignInUnconfirmed { app } => Text::line(messages::sign_in_unconfirmed(app_name(*app))),
        Outcome::Accounts { .. }
        | Outcome::Verified { .. }
        | Outcome::Settings { .. }
        | Outcome::Continue { .. }
        | Outcome::Done { .. }
        | Outcome::SessionHeld { .. }
        | Outcome::SignInStarted { .. }
        | Outcome::SignInCancelled
        | Outcome::Subscribed { .. }
        | Outcome::ShuttingDown
        | Outcome::Other => Text::default(),
    }
}

/// The result of a switch, with why `next` chose the account, the email, and the known windows, when there
/// are any, in one parenthesis. Under it, an account that is out says so, and when it is back, as the list
/// does; and when sessions already running keep their account, a line says that.
fn switched(switch: &Switch<'_>, now: Timestamp, tz: &TimeZone) -> Vec<String> {
    let account = switch.account;
    let usage = match &account.usage {
        Usage::Known(usage) if !usage.windows.is_empty() => Some(short_usage(usage)),
        _ => None,
    };
    let why = switch.picked.and_then(picked_words).map(str::to_owned);
    let details: Vec<String> = why
        .into_iter()
        .chain(account.email.iter().cloned())
        .chain(usage)
        .collect();
    let details = if details.is_empty() {
        String::new()
    } else {
        format!(" ({})", details.join(" · "))
    };
    let mut lines = vec![format!(
        "{}: switched to {}{details}",
        app_name(switch.app),
        account.name
    )];
    if let Usage::Known(usage) = &account.usage
        && usage.status == Status::Out
    {
        let back = usage
            .back_at
            .map(|at| format!(" · back {}", format_time(at.into(), now, tz)))
            .unwrap_or_default();
        lines.push(format!("{} is out{back}", account.name));
    }
    if switch.sessions_stay {
        lines.push(String::from(
            "Running codex sessions keep their account until you restart them.",
        ));
    }
    lines
}

/// What a switch result says, as [`switched`] words it.
struct Switch<'a> {
    app: api::App,
    account: &'a AccountEntry,
    picked: Option<Picked>,
    sessions_stay: bool,
}

/// Why `next` chose the account, in a few words.
fn picked_words(picked: Picked) -> Option<&'static str> {
    match picked {
        Picked::MostRoom => Some("most room"),
        Picked::OnlyOneWithRoom => Some("only one with room"),
        Picked::WeeklyResetsFirst => Some("its week resets first"),
        Picked::NextInLine => Some("next in line"),
        Picked::Other => None,
    }
}

/// What to do once the desktop app is open at its sign-in screen.
fn desktop_sign_in() -> String {
    String::from(
        "claude-desktop: sign in to the next account in the app, then run hotswap claude-desktop list to save it.",
    )
}

/// The auto-swap default, then one line per app that can auto-swap.
pub fn auto_swap_status(auto_swap: &AutoSwapSettings) -> Vec<String> {
    let mut lines = vec![format!("auto-swap default: {}", on_off(auto_swap.default))];
    for app in auto_swap.apps.iter().filter(|app| App::try_from(app.app).is_ok()) {
        let source = if app.follows_default {
            " (follows the default)"
        } else {
            ""
        };
        lines.push(format!("{}: {}{source}", app_name(app.app), on_off(app.on)));
    }
    lines
}

#[cfg(test)]
mod tests {
    use hotswap_protocol::accounts::{AccountId, WarningCode};
    use hotswap_protocol::settings::AppAutoSwap;
    use hotswap_protocol::sign_in::{AfterSignedInOut, SignedInOut};

    use super::*;
    use crate::testing::api::{account, usage};
    use crate::testing::now;

    fn id(name: &str) -> AccountId {
        AccountId {
            key: format!("key-{name}"),
            name: name.to_owned(),
        }
    }

    fn switch(app: api::App, account: AccountEntry) -> Outcome {
        Outcome::Switched {
            app,
            from: None,
            account,
            picked: None,
            sessions_stay: false,
            warnings: vec![],
        }
    }

    #[test]
    fn next_says_why_it_chose_the_account_first_in_the_parenthesis() {
        let work = AccountEntry {
            email: Some("w@x.com".into()),
            ..account("work", usage(18.0, 40.0))
        };
        let next = |picked: Picked| Outcome::Switched {
            app: api::App::ClaudeCode,
            from: None,
            account: work.clone(),
            picked: Some(picked),
            sessions_stay: false,
            warnings: vec![],
        };
        assert_eq!(
            text(&next(Picked::MostRoom), now(), &TimeZone::UTC).lines,
            ["claude-code: switched to work (most room · w@x.com · 5h 18%, 7d 40%)"]
        );
        assert_eq!(
            text(&next(Picked::OnlyOneWithRoom), now(), &TimeZone::UTC).lines,
            ["claude-code: switched to work (only one with room · w@x.com · 5h 18%, 7d 40%)"]
        );
        assert_eq!(
            text(&next(Picked::WeeklyResetsFirst), now(), &TimeZone::UTC).lines,
            ["claude-code: switched to work (its week resets first · w@x.com · 5h 18%, 7d 40%)"]
        );
        assert_eq!(
            text(&next(Picked::NextInLine), now(), &TimeZone::UTC).lines,
            ["claude-code: switched to work (next in line · w@x.com · 5h 18%, 7d 40%)"]
        );
        assert_eq!(
            text(&next(Picked::Other), now(), &TimeZone::UTC).lines,
            ["claude-code: switched to work (w@x.com · 5h 18%, 7d 40%)"]
        );
    }

    #[test]
    fn a_switch_names_the_email_and_known_windows() {
        let work = AccountEntry {
            email: Some("w@x.com".into()),
            ..account("work", usage(18.0, 40.0))
        };
        assert_eq!(
            text(&switch(api::App::ClaudeCode, work), now(), &TimeZone::UTC).lines,
            ["claude-code: switched to work (w@x.com · 5h 18%, 7d 40%)"]
        );
        let unknown = account(
            "work",
            Usage::Unknown {
                rate_limited_until: None,
            },
        );
        assert_eq!(
            text(&switch(api::App::ClaudeDesktop, unknown), now(), &TimeZone::UTC).lines,
            ["claude-desktop: switched to work"]
        );
    }

    #[test]
    fn a_switch_to_an_account_that_is_out_says_so_and_when_it_is_back() {
        let side = AccountEntry {
            email: Some("s@x.com".into()),
            ..account("side", usage(100.0, 40.0))
        };
        assert_eq!(
            text(&switch(api::App::ClaudeCode, side), now(), &TimeZone::UTC).lines,
            [
                "claude-code: switched to side (s@x.com · 5h 100%, 7d 40%)",
                "side is out · back 1 PM"
            ]
        );
        let unknown_back = account(
            "side",
            Usage::Known(api::KnownUsage {
                back_at: None,
                ..match usage(100.0, 40.0) {
                    Usage::Known(known) => known,
                    _ => unreachable!(),
                }
            }),
        );
        assert_eq!(
            text(&switch(api::App::ClaudeCode, unknown_back), now(), &TimeZone::UTC).lines[1],
            "side is out"
        );
    }

    #[test]
    fn a_codex_switch_says_running_sessions_keep_their_account_only_while_one_runs() {
        let work = account(
            "work",
            Usage::Unknown {
                rate_limited_until: None,
            },
        );
        let codex = |sessions_stay: bool| Outcome::Switched {
            app: api::App::Codex,
            from: None,
            account: work.clone(),
            picked: None,
            sessions_stay,
            warnings: vec![],
        };
        assert_eq!(
            text(&codex(true), now(), &TimeZone::UTC).lines,
            [
                "codex: switched to work",
                "Running codex sessions keep their account until you restart them."
            ]
        );
        assert_eq!(
            text(&codex(false), now(), &TimeZone::UTC).lines,
            ["codex: switched to work"]
        );
    }

    #[test]
    fn what_a_switch_could_not_bring_back_is_a_warning() {
        let outcome = Outcome::Switched {
            app: api::App::Codex,
            from: Some(id("home")),
            account: account("work", usage(1.0, 1.0)),
            picked: None,
            sessions_stay: false,
            warnings: vec![Warning {
                code: WarningCode::RestartDaemonFailed,
                message: "codex: couldn't restart Codex's background daemon.".into(),
            }],
        };
        assert_eq!(
            text(&outcome, now(), &TimeZone::UTC).warnings,
            ["codex: couldn't restart Codex's background daemon."]
        );
    }

    #[test]
    fn account_results_read_as_specified() {
        assert_eq!(
            text(
                &Outcome::Renamed {
                    app: api::App::Codex,
                    old_name: "a".into(),
                    account: account("b", usage(1.0, 1.0))
                },
                now(),
                &TimeZone::UTC
            )
            .lines,
            ["renamed a to b"]
        );
        assert_eq!(
            text(
                &Outcome::Removed {
                    app: api::App::Codex,
                    account: id("a")
                },
                now(),
                &TimeZone::UTC
            )
            .lines,
            ["codex: removed a"]
        );
        assert_eq!(
            text(
                &Outcome::SignedIn {
                    app: api::App::Codex,
                    account: account("a", usage(1.0, 1.0)),
                    new_account: true,
                    warnings: vec![],
                    out: None,
                },
                now(),
                &TimeZone::UTC
            )
            .lines,
            ["codex: saved a"]
        );
    }

    #[test]
    fn a_sign_in_to_an_out_account_says_what_hotswap_did_after_saving_it() {
        let outcome = Outcome::SignedIn {
            app: api::App::ClaudeCode,
            account: account("syed3", usage(100.0, 1.0)),
            new_account: true,
            warnings: vec![],
            out: Some(SignedInOut {
                back_at: None,
                then: AfterSignedInOut::Switched { to: id("work") },
                message: "claude-code: syed3 is out until 3:40 PM, so hotswap switched to work".into(),
            }),
        };
        assert_eq!(
            text(&outcome, now(), &TimeZone::UTC).lines,
            [
                "claude-code: saved syed3",
                "claude-code: syed3 is out until 3:40 PM, so hotswap switched to work"
            ]
        );
    }

    #[test]
    fn a_desktop_sign_in_says_to_sign_in_in_the_app_and_list() {
        let started = Outcome::SignInStarted {
            sign_in: "si-1".into(),
            app: api::App::ClaudeDesktop,
            expires_at: jiff::Timestamp::UNIX_EPOCH.into(),
            step: SignInStep::InApp,
            warnings: vec![],
        };
        assert!(
            text(&started, now(), &TimeZone::UTC).lines[0]
                .starts_with("claude-desktop: sign in to the next account in the app")
        );
    }

    #[test]
    fn a_spend_prints_its_checklist_and_its_switchs_warnings_go_to_standard_error() {
        let outcome = Outcome::ResetSpent {
            app: api::App::Codex,
            account: account("work", usage(0.0, 0.0)),
            reset: api::SpentReset {
                id: "c1".into(),
                kind: api::ResetKind::Full,
            },
            cleared: vec![],
            windows_reset: Some(2),
            active: AfterReset::Switched {
                from: Some(id("home")),
                to: id("work"),
                active_out: true,
                warnings: vec![Warning {
                    code: WarningCode::RestartDaemonFailed,
                    message: "codex: couldn't restart Codex's background daemon.".into(),
                }],
            },
            waits_ended: 0,
            threads_continuing: 0,
        };
        let shown = text(&outcome, now(), &TimeZone::UTC);
        assert_eq!(shown.lines[0], "  ✓ Spent a full reset on work: reset 2 windows");
        assert_eq!(shown.lines[2], "  ✓ Switched codex to work: home was out");
        assert_eq!(shown.warnings, ["codex: couldn't restart Codex's background daemon."]);
    }

    #[test]
    fn results_with_views_of_their_own_print_nothing_here() {
        assert_eq!(text(&Outcome::SignInCancelled, now(), &TimeZone::UTC), Text::default());
        assert_eq!(text(&Outcome::ShuttingDown, now(), &TimeZone::UTC), Text::default());
        assert_eq!(text(&Outcome::Other, now(), &TimeZone::UTC), Text::default());
    }

    #[test]
    fn auto_swap_status_marks_apps_that_follow_the_default() {
        let auto_swap = AutoSwapSettings {
            default: true,
            apps: vec![
                AppAutoSwap {
                    app: api::App::ClaudeCode,
                    on: true,
                    follows_default: true,
                },
                AppAutoSwap {
                    app: api::App::Codex,
                    on: false,
                    follows_default: false,
                },
                AppAutoSwap {
                    app: api::App::Other,
                    on: true,
                    follows_default: true,
                },
            ],
        };
        assert_eq!(
            auto_swap_status(&auto_swap),
            [
                "auto-swap default: on",
                "claude-code: on (follows the default)",
                "codex: off"
            ]
        );
    }
}
