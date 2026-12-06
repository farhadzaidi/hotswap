//! The fixed texts hotswap shows: wakes, refusals, the daemon's log lines, and the words a result and the
//! log share. `results` turns the API's results into the CLI's text with them.

use std::fmt::Display;

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::model::{AccountName, App, SignedOutReason};
use crate::output::Absence;
use crate::refusal::{Refusal, RemoteRefusal};
use crate::remote::setup::FolderProblem;
use crate::service::SpendFailure;
use crate::session::hook::HeadlessStop;
use crate::settings::{DebugSettings, EarlySwitch};
use crate::switching::Restore;
use crate::switching::new_login::StayReason;
use crate::time::format_time;
use crate::usage::resets::{Blocker, Kind, Which};

/// The longest client name or version the log keeps.
const CLIENT_LABEL_CHARS: usize = 64;

/// The message that wakes a session stopped by a usage limit. A continued Codex thread gets it too.
pub fn wake(name: &AccountName) -> String {
    format!(
        "[hotswap] A usage limit may have interrupted your last turn. Your current account, {name}, has usage \
         available. Continue the work you were doing when the limit hit. If you were running subagents or \
         coordinating other sessions that also stopped at the limit, tell them to continue too. If nothing was \
         interrupted, end your turn without replying."
    )
}

/// The message for the session that started headless sessions which stopped at a usage limit, or `None`
/// when there are none.
pub fn headless(stops: &[HeadlessStop], name: &AccountName, now: Timestamp, tz: &TimeZone) -> Option<String> {
    let describe = |stop: &HeadlessStop| {
        let at = format_time(stop.at, now, tz);
        match &stop.cwd {
            Some(cwd) => format!("{} (in {cwd}, at {at})", stop.session_id),
            None => format!("{} (at {at})", stop.session_id),
        }
    };
    match stops {
        [] => None,
        [stop] => Some(format!(
            "[hotswap] A headless Claude session you started stopped at a usage limit: {}. Your current account, \
             {name}, has usage available. If its work is unfinished, resume it with `claude -p --resume {}` or run \
             it again.",
            describe(stop),
            stop.session_id
        )),
        stops => {
            let list: Vec<String> = stops.iter().map(describe).collect();
            Some(format!(
                "[hotswap] Headless Claude sessions you started stopped at a usage limit:\n- {}\nYour current \
                 account, {name}, has usage available. If their work is unfinished, resume each one with \
                 `claude -p --resume <session id>` or run it again.",
                list.join("\n- ")
            ))
        }
    }
}

/// What a refusal says. Times in it are local, and relative to `now`.
pub fn refusal(refusal: &Refusal, now: Timestamp, tz: &TimeZone) -> String {
    match refusal {
        // An app that isn't here has nothing to fix, so it says what every command says of it.
        Refusal::SetupProblem { app, problem } if problem.means_absent() => {
            Absence::Setup(&problem.to_string()).line(*app)
        }
        Refusal::SetupProblem { app, problem } => {
            format!("{app}: {problem}. hotswap won't manage it until that's fixed.")
        }
        Refusal::NoSuchAccount { app, name } => format!("{app}: no saved account is named {name}"),
        Refusal::NoSuchKey { app, key } => format!("{app}: no saved account has the key {key}"),
        Refusal::NameTaken { name } => format!("the name {name} is already taken"),
        Refusal::ReservedName { name } => {
            format!("{name} can't be an account's name: hotswap reset {name} is a command of its own")
        }
        Refusal::SignedOut {
            app,
            name,
            reason,
            email,
        } => {
            let who = email
                .as_deref()
                .map_or_else(|| String::from("that account"), |email| format!("as {email}"));
            format!(
                "{app}: {name} is signed out ({}). Run hotswap {app} login and sign in {who}.",
                signed_out_reason(*reason)
            )
        }
        Refusal::ActiveLogin { app, name } => {
            format!("{app}: {name} is the active login. Switch to another account first.")
        }
        Refusal::TooFewAccounts => String::from("Need at least 2 saved accounts. Log in to another account first."),
        Refusal::NoAccountWithRoom {
            app,
            any_signed_out,
            first_back,
        } => every_other_out(*app, *any_signed_out, *first_back, now, tz),
        Refusal::AppDidNotQuit { app } => {
            format!("The {} did not quit. Quit it yourself and try again.", app_title(*app))
        }
        Refusal::CannotSaveLogin { app } => {
            format!("{app}: hotswap couldn't save the current login, so it changed nothing.")
        }
        Refusal::AccountUnconfirmed { app } => sign_in_unconfirmed(app),
        Refusal::ApiKeyLogin => String::from("codex: that is an API-key login. hotswap manages only ChatGPT logins."),
        Refusal::NoCodexLogin => String::from("codex login left no auth.json"),
        Refusal::NoSuchSignIn => String::from("The sign-in ended before it finished. Start it again."),
        Refusal::Setting(error) => error.to_string(),
        Refusal::DesktopSessions => {
            String::from("claude-desktop has no sessions to hold; only claude-code and codex sessions are held")
        }
        // A reset's refusals are headlines: `reset` prints what to do next under them (`output::reset`).
        Refusal::DesktopResets => String::from(
            "claude-desktop can't spend banked resets: they belong to the account, and Claude Code spends them",
        ),
        Refusal::NoMatchingAccount { account } => {
            format!("No saved claude-code or codex account matches {account}")
        }
        Refusal::AmbiguousAccount { account } => format!("{account} is saved for claude-code and codex"),
        Refusal::ResetsUnknown { name } => format!("Can't read {name}'s banked resets right now"),
        Refusal::NoResets { name } => format!("{name} has no banked resets"),
        Refusal::NoSuchReset { name, asked, .. } => match asked {
            Which::Kind(kind) => format!("{name} has no {} reset", kind_word(*kind)),
            Which::Id(id) => format!("{name} has no banked reset {id}"),
        },
        Refusal::ResetNotUsable {
            name,
            asked,
            blockers,
            banked,
        } => {
            let why = blockers
                .iter()
                .map(|&blocker| blocker_text(blocker))
                .collect::<Vec<_>>()
                .join(", ");
            match asked {
                Which::Kind(kind) => {
                    let several = banked
                        .kinds
                        .iter()
                        .any(|counted| counted.kind == *kind && counted.count > 1);
                    let resets = if several { "resets" } else { "reset" };
                    format!("{name}'s {} {resets} can't be used now ({why})", kind_word(*kind))
                }
                Which::Id(id) => format!("{name}'s reset {id} can't be used now ({why})"),
            }
        }
        Refusal::ResetRefused { name, answer, reason } => {
            let reason = reason
                .as_deref()
                .map(|reason| format!(" ({})", reason.replace('_', " ")))
                .unwrap_or_default();
            format!("No reset spent on {name}: {}{reason}", spend_answer(answer))
        }
        Refusal::ResetFailed { name, failure } => spend_failed(name, *failure),
        Refusal::Remote(refusal) => remote_refusal(refusal),
    }
}

/// A remote refusal as a headline: the remote commands print rows and what to do next under it
/// (`output::remote`).
fn remote_refusal(refusal: &RemoteRefusal) -> String {
    match refusal {
        RemoteRefusal::NotSetUp { needs_sign_in: false } => String::from("Remote isn't set up"),
        RemoteRefusal::NotSetUp { needs_sign_in: true } => {
            String::from("Remote isn't set up: the remote config isn't signed in")
        }
        RemoteRefusal::NoSuchSession { name, .. } => format!("No running Claude Code session is named {name}"),
        RemoteRefusal::AmbiguousSession { name, .. } => format!("{name} names several sessions"),
        RemoteRefusal::OrchestratorSession { session } => {
            format!("{session} is the orchestrator, which hotswap keeps running")
        }
        RemoteRefusal::InsideOrchestrator => {
            String::from("hotswap remote remove can't run inside the orchestrator, which it would stop")
        }
        RemoteRefusal::FolderRefused { folder, why } => match why {
            FolderProblem::Home => String::from(
                "The orchestrator can't work in your home folder, where Claude Code never saves folder trust",
            ),
            FolderProblem::Untrusted => format!("Claude Code doesn't trust {} yet", folder.display()),
            FolderProblem::NotGiven => String::from("The orchestrator has no folder yet"),
            FolderProblem::NotAFolder => format!("{} isn't a folder", folder.display()),
        },
        RemoteRefusal::ProjectsFolder { path } => format!(
            "{} is a folder of its own, so the remote config can't share your conversations",
            path.display()
        ),
        RemoteRefusal::PermissionMode { given } => format!("{given} isn't a permission mode"),
        RemoteRefusal::AccountNeeded { accounts, .. } if accounts.is_empty() => {
            String::from("No saved claude-code accounts yet")
        }
        RemoteRefusal::AccountNeeded { given: None, .. } => {
            String::from("Remote isn't set up yet. Pick the account it should use:")
        }
        RemoteRefusal::AccountNeeded { given: Some(name), .. } => {
            format!("No saved claude-code account is named {name}. Pick one of these:")
        }
        RemoteRefusal::NotReserve { account } => format!("{} isn't a reserve account", account.name),
        RemoteRefusal::OtherAccount { .. } => String::from("Remote is signed in to another account"),
        RemoteRefusal::WrongAccount { .. } => {
            String::from("Signed in as the wrong account, so hotswap signed it out and started nothing")
        }
        RemoteRefusal::SignInIncomplete => String::from("The sign-in didn't complete, so remote isn't set up"),
        RemoteRefusal::DidNotStop { what } => format!("{what} didn't stop, so nothing else was removed"),
    }
}

/// Why a request to spend a reset failed, and whether the reset may have been spent all the same.
fn spend_failed(name: &AccountName, failure: SpendFailure) -> String {
    match failure {
        SpendFailure::Rejected => format!("The service rejected {name}'s login, so no reset was spent"),
        SpendFailure::RateLimited => format!("The service asked hotswap to wait, so no reset was spent on {name}"),
        SpendFailure::Unsure => {
            format!("The request to spend {name}'s reset failed, and the reset may have been spent")
        }
    }
}

/// A kind of reset as the list, `reset list`, and messages name it.
pub(crate) fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::Full => "full",
        Kind::FiveHour => "5-hour",
        Kind::Weekly => "weekly",
        Kind::Fable => "Fable",
    }
}

/// Why a banked reset can't be used now, in the words the list and the refusals share.
pub(crate) fn blocker_text(blocker: Blocker) -> &'static str {
    match blocker {
        Blocker::Cooldown => "cooldown",
        Blocker::BlockedWeekly => "blocked weekly",
        Blocker::NeedsLimit => "needs a limit",
        Blocker::Other => "not usable now",
    }
}

/// What a service's answer to a spend that spent nothing means.
fn spend_answer(answer: &str) -> String {
    match answer {
        "already_used" => String::from("that reset was already used"),
        "not_limited" => String::from("the account isn't at a limit that reset clears"),
        "nothing_to_reset" => String::from("the account isn't at a limit"),
        "cooldown" => String::from("resets are cooling down; try again later"),
        "ineligible" => String::from("the account can't spend it"),
        "unavailable" => String::from("the reset is unavailable right now"),
        "no_credit" => String::from("the account has no reset credit left"),
        "already_redeemed" => String::from("that credit was already redeemed"),
        other => other.replace('_', " "),
    }
}

/// The log's line for a spent reset.
pub fn reset_spent(app: App, name: &AccountName, id: &str) -> String {
    format!("{app}: spent a banked reset ({id}) on {name}")
}

/// Why a login is marked signed out, as the log and the refusals say it.
pub fn signed_out_reason(reason: SignedOutReason) -> &'static str {
    match reason {
        SignedOutReason::Rejected => "the service rejected it",
        SignedOutReason::Expired => "login expired",
        SignedOutReason::LoggedOut => "logged out",
    }
}

/// What `list` shows for a signed-out login: the reason when it is that the login expired, else that it is
/// signed out.
pub fn signed_out_note(reason: SignedOutReason) -> &'static str {
    match reason {
        SignedOutReason::Expired => signed_out_reason(reason),
        SignedOutReason::Rejected | SignedOutReason::LoggedOut => "signed out",
    }
}

/// The log line for a new signed-out mark.
pub fn signed_out_log(app: App, name: &AccountName, reason: SignedOutReason) -> String {
    signed_out_line(app, name, signed_out_reason(reason))
}

/// A signed-out login and how to sign in to it again, with `why` it is signed out.
pub(crate) fn signed_out_line(app: impl Display, name: impl Display, why: &str) -> String {
    format!("{app}: {name} is signed out ({why}); sign in to it again with hotswap {app} login")
}

fn app_title(app: App) -> &'static str {
    match app {
        App::ClaudeCode => "Claude Code",
        App::ClaudeDesktop => "Claude desktop app",
        App::Codex => "Codex app",
    }
}

/// Why `next` switched nothing, with when the first account is back when that is known.
fn every_other_out(
    app: App,
    any_signed_out: bool,
    first_back: Option<Timestamp>,
    now: Timestamp,
    tz: &TimeZone,
) -> String {
    let state = if any_signed_out {
        "signed out or at its usage limit"
    } else {
        "at its usage limit"
    };
    let back = first_back
        .map(|back| format!(" The first one is back at {}.", format_time(back, now, tz)))
        .unwrap_or_default();
    format!("Every other {app} account is {state}.{back}")
}

pub fn renamed(old: impl Display, new: impl Display) -> String {
    format!("renamed {old} to {new}")
}

pub fn removed(app: impl Display, name: impl Display) -> String {
    format!("{app}: removed {name}")
}

/// The result of a sign-in: a new account is saved, a known one is updated.
pub fn signed_in(app: impl Display, name: impl Display, new_account: bool) -> String {
    let verb = if new_account { "saved" } else { "updated" };
    format!("{app}: {verb} {name}")
}

/// What hotswap did about a sign-in to an account that is out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutFollowUp<'a> {
    Switched { to: &'a str },
    Stayed(StayReason),
    SwitchFailed { message: &'a str },
}

/// A sign-in landed on an account that is out: when it is back, and what hotswap did about it. Times are
/// local, and relative to `now`.
pub fn signed_in_out(
    app: App,
    name: impl Display,
    back_at: Option<Timestamp>,
    follow_up: OutFollowUp<'_>,
    now: Timestamp,
    tz: &TimeZone,
) -> String {
    let back = back_at
        .map(|back| format!(" until {}", format_time(back, now, tz)))
        .unwrap_or_default();
    let out = format!("{app}: {name} is out{back}");
    match follow_up {
        OutFollowUp::Switched { to } => format!("{out}, so hotswap switched to {to}"),
        OutFollowUp::Stayed(reason) => format!("{out}, and {reason}, so hotswap stays on it"),
        OutFollowUp::SwitchFailed { message } => {
            format!("{out}, and hotswap couldn't switch to another account: {message}")
        }
    }
}

/// A sign-in that worked, whose account the service hasn't confirmed yet.
pub fn sign_in_unconfirmed(app: impl Display) -> String {
    format!(
        "{app}: the sign-in worked, but hotswap couldn't confirm the account yet. Run hotswap {app} list in a moment."
    )
}

/// The warning when bringing something back after a switch failed, with what to run.
pub fn restore_failed(app: App, restore: Restore) -> String {
    match restore {
        Restore::Reopen => format!("{app}: couldn't reopen the {}. Open it yourself.", app_title(app)),
        Restore::RestartDaemon => {
            String::from("codex: couldn't restart Codex's background daemon. Run codex app-server daemon restart.")
        }
    }
}

/// The log line when a Codex thread couldn't be continued, with what to run instead.
pub fn continue_failed(thread: &str) -> String {
    format!("codex: couldn't continue thread {thread}. Run codex resume {thread}.")
}

/// A failure the user can't fix from the message alone. The log has the details.
pub fn failed(what: &str) -> String {
    format!("couldn't {what}; hotswap.log says why")
}

/// The refusal to load state written by a newer hotswap.
pub fn state_too_new(version: u32) -> String {
    format!("state.json is from a newer hotswap (version {version}). Update hotswap, then restart the daemon.")
}

/// A request whose kind the daemon doesn't know.
pub fn unknown_request(kind: &str) -> String {
    format!("the daemon doesn't know the request {kind}; it may be older than this client")
}

/// A request that is malformed or misses a field, with what is wrong.
pub fn bad_request(problem: &str) -> String {
    format!("the request is malformed: {problem}")
}

/// A client that speaks another API version than the daemon.
pub fn unsupported_version(daemon: u32, client: u32) -> String {
    format!("the daemon speaks API version {daemon}, and the client {client}; update the older one")
}

/// The daemon stopped while a request waited for its answer.
pub const SHUTTING_DOWN: &str = "the daemon stopped before it answered";

/// A client's name and version for the log. The client chose them, so control characters go and each is
/// cut short.
pub fn client_label(name: &str, version: &str) -> String {
    let clean = |text: &str| -> String {
        text.chars()
            .filter(|c| !c.is_control())
            .take(CLIENT_LABEL_CHARS)
            .collect()
    };
    format!("{} {}", clean(name), clean(version))
}

/// Detailed logging, then each debug override that is set, named as in `settings.json`.
pub fn debug_status(debug: &DebugSettings) -> Vec<String> {
    let mut lines = vec![format!("detailed logging: {}", on_off(debug.log))];
    let mut set = |key: &str, value: String| lines.push(format!("debug.{key}: {value}"));
    match debug.early_switch {
        Some(EarlySwitch::Percent(percent)) => set("early_switch", format!("{percent}%")),
        Some(EarlySwitch::Off) => set("early_switch", String::from("off")),
        None => {}
    }
    if let Some(seconds) = debug.settle_seconds {
        set("settle_seconds", seconds.to_string());
    }
    if let Some(minutes) = debug.early_check_minutes {
        set("early_check_minutes", minutes.to_string());
    }
    if let Some(endpoints) = &debug.endpoints {
        for (key, url) in [
            ("anthropic", &endpoints.anthropic),
            ("anthropic_token", &endpoints.anthropic_token),
            ("chatgpt", &endpoints.chatgpt),
            ("openai_token", &endpoints.openai_token),
        ] {
            if let Some(url) = url {
                set(&format!("endpoints.{key}"), url.clone());
            }
        }
    }
    if debug.file_stores {
        set("file_stores", String::from("on"));
    }
    lines
}

/// How to approve hotswap's Codex hook, which Codex runs only once approved.
pub(crate) fn approve_codex_hook() -> &'static str {
    "approve it: run codex in a terminal and trust it, or use /hooks there"
}

pub(crate) fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;
    use crate::model::AccountKey;
    use crate::settings::SettingsError;
    use crate::setup::SetupProblem;
    use crate::testing::now;
    use crate::usage::resets::Banked;

    fn name(s: &str) -> AccountName {
        AccountName::new(s).unwrap()
    }

    fn refused(refusal: &Refusal) -> String {
        super::refusal(refusal, now(), &TimeZone::UTC)
    }

    #[test]
    fn a_sign_in_to_an_out_account_says_when_it_is_back_and_what_hotswap_did() {
        let back = Some(now() + SignedDuration::from_mins(100));
        let said = |back, follow_up| signed_in_out(App::ClaudeCode, "syed3", back, follow_up, now(), &TimeZone::UTC);
        assert_eq!(
            said(back, OutFollowUp::Switched { to: "work" }),
            "claude-code: syed3 is out until 1:40 PM, so hotswap switched to work"
        );
        assert_eq!(
            said(back, OutFollowUp::Stayed(StayReason::NoAccountWithRoom)),
            "claude-code: syed3 is out until 1:40 PM, and no other account has room, so hotswap stays on it"
        );
        assert_eq!(
            said(None, OutFollowUp::Stayed(StayReason::AutoSwapOff)),
            "claude-code: syed3 is out, and auto-swap is off, so hotswap stays on it"
        );
        assert_eq!(
            said(back, OutFollowUp::SwitchFailed { message: "it broke" }),
            "claude-code: syed3 is out until 1:40 PM, and hotswap couldn't switch to another account: it broke"
        );
    }

    #[test]
    fn remote_refusals_are_headlines_that_leave_what_to_do_next_to_the_command() {
        let headline = |refusal: RemoteRefusal| refused(&Refusal::Remote(refusal));
        assert_eq!(
            headline(RemoteRefusal::NotSetUp { needs_sign_in: true }),
            "Remote isn't set up: the remote config isn't signed in"
        );
        assert_eq!(
            headline(RemoteRefusal::PermissionMode { given: "yolo".into() }),
            "yolo isn't a permission mode"
        );
        assert_eq!(
            headline(RemoteRefusal::AccountNeeded {
                given: Some("x".into()),
                accounts: vec![]
            }),
            "No saved claude-code accounts yet"
        );
    }

    #[test]
    fn a_setup_problem_refuses_with_the_problem() {
        let overridden = Refusal::SetupProblem {
            app: App::ClaudeCode,
            problem: SetupProblem::Environment(vec!["ANTHROPIC_API_KEY".into()]),
        };
        assert_eq!(
            refused(&overridden),
            "claude-code: ANTHROPIC_API_KEY is set, so Claude Code bypasses the saved login. hotswap won't manage it \
             until that's fixed."
        );
        let unreadable = Refusal::SetupProblem {
            app: App::Codex,
            problem: SetupProblem::Unreadable("couldn't read config.toml".into()),
        };
        assert_eq!(
            refused(&unreadable),
            "codex: couldn't read config.toml. hotswap won't manage it until that's fixed."
        );
    }

    #[test]
    fn an_app_that_isnt_here_refuses_with_the_line_every_command_says_of_it() {
        let lacking = Refusal::SetupProblem {
            app: App::ClaudeDesktop,
            problem: SetupProblem::NotAvailable,
        };
        assert_eq!(refused(&lacking), "claude-desktop: not available on this OS");
        let elsewhere = Refusal::SetupProblem {
            app: App::ClaudeDesktop,
            problem: SetupProblem::NotInstalled {
                path: "/Applications/Claude.app".into(),
            },
        };
        assert_eq!(
            refused(&elsewhere),
            "claude-desktop: not installed at /Applications/Claude.app"
        );
    }

    #[test]
    fn refusals_about_accounts_name_the_app_and_the_account() {
        assert_eq!(
            refused(&Refusal::NoSuchAccount {
                app: App::ClaudeCode,
                name: name("nobody")
            }),
            "claude-code: no saved account is named nobody"
        );
        assert_eq!(
            refused(&Refusal::NoSuchKey {
                app: App::Codex,
                key: AccountKey::new("user-1", "ws-1")
            }),
            "codex: no saved account has the key user-1/ws-1"
        );
        assert_eq!(
            refused(&Refusal::NameTaken { name: name("work") }),
            "the name work is already taken"
        );
        assert_eq!(
            refused(&Refusal::TooFewAccounts),
            "Need at least 2 saved accounts. Log in to another account first."
        );
    }

    #[test]
    fn refusals_about_banked_resets_are_headlines_that_say_why_nothing_was_spent() {
        let work = name("work");
        for (refusal, expected) in [
            (
                Refusal::DesktopResets,
                "claude-desktop can't spend banked resets: they belong to the account, and Claude Code spends \
                 them",
            ),
            (
                Refusal::NoMatchingAccount {
                    account: "nobody".into(),
                },
                "No saved claude-code or codex account matches nobody",
            ),
            (
                Refusal::AmbiguousAccount { account: "work".into() },
                "work is saved for claude-code and codex",
            ),
            (
                Refusal::ResetsUnknown { name: work.clone() },
                "Can't read work's banked resets right now",
            ),
            (Refusal::NoResets { name: work.clone() }, "work has no banked resets"),
            (
                Refusal::ResetRefused {
                    name: work.clone(),
                    answer: "not_limited".into(),
                    reason: Some("not_limited".into()),
                },
                "No reset spent on work: the account isn't at a limit that reset clears (not limited)",
            ),
            (
                Refusal::ResetFailed {
                    name: work.clone(),
                    failure: SpendFailure::Unsure,
                },
                "The request to spend work's reset failed, and the reset may have been spent",
            ),
            (
                Refusal::ResetFailed {
                    name: work.clone(),
                    failure: SpendFailure::RateLimited,
                },
                "The service asked hotswap to wait, so no reset was spent on work",
            ),
            (
                Refusal::ReservedName { name: name("list") },
                "list can't be an account's name: hotswap reset list is a command of its own",
            ),
        ] {
            assert_eq!(refused(&refusal), expected);
        }
        assert_eq!(
            reset_spent(App::Codex, &work, "c1"),
            "codex: spent a banked reset (c1) on work"
        );
    }

    #[test]
    fn a_refusal_of_the_reset_asked_for_names_the_kind_or_the_id() {
        let work = name("work");
        let kind = |kind| Which::Kind(kind);
        let held = |count| Banked {
            count,
            kinds: vec![crate::usage::resets::KindCount {
                kind: Kind::Full,
                count,
                usable: 0,
                blockers: vec![Blocker::Cooldown],
            }],
            ..Banked::default()
        };
        for (refusal, expected) in [
            (
                Refusal::NoSuchReset {
                    name: work.clone(),
                    asked: kind(Kind::Full),
                    banked: Box::default(),
                },
                "work has no full reset",
            ),
            (
                Refusal::NoSuchReset {
                    name: work.clone(),
                    asked: Which::Id("g9".into()),
                    banked: Box::default(),
                },
                "work has no banked reset g9",
            ),
            (
                Refusal::ResetNotUsable {
                    name: work.clone(),
                    asked: kind(Kind::Full),
                    blockers: vec![Blocker::Cooldown],
                    banked: Box::new(held(1)),
                },
                "work's full reset can't be used now (cooldown)",
            ),
            (
                Refusal::ResetNotUsable {
                    name: work.clone(),
                    asked: kind(Kind::Full),
                    blockers: vec![Blocker::Cooldown],
                    banked: Box::new(held(2)),
                },
                "work's full resets can't be used now (cooldown)",
            ),
            (
                Refusal::ResetNotUsable {
                    name: work.clone(),
                    asked: Which::Id("g1".into()),
                    blockers: vec![Blocker::NeedsLimit],
                    banked: Box::new(held(1)),
                },
                "work's reset g1 can't be used now (needs a limit)",
            ),
        ] {
            assert_eq!(refused(&refusal), expected);
        }
    }

    #[test]
    fn refusals_about_signing_in_say_what_went_wrong() {
        assert_eq!(
            refused(&Refusal::CannotSaveLogin {
                app: App::ClaudeDesktop
            }),
            "claude-desktop: hotswap couldn't save the current login, so it changed nothing."
        );
        assert_eq!(
            refused(&Refusal::AccountUnconfirmed { app: App::Codex }),
            sign_in_unconfirmed(App::Codex)
        );
        assert_eq!(
            refused(&Refusal::ApiKeyLogin),
            "codex: that is an API-key login. hotswap manages only ChatGPT logins."
        );
        assert_eq!(refused(&Refusal::NoCodexLogin), "codex login left no auth.json");
        assert_eq!(
            refused(&Refusal::NoSuchSignIn),
            "The sign-in ended before it finished. Start it again."
        );
    }

    #[test]
    fn refusals_about_settings_say_what_to_do() {
        assert_eq!(
            refused(&Refusal::Setting(SettingsError::NoAutoSwap(App::ClaudeDesktop))),
            "claude-desktop can't switch on its own, because it has no usage-limit hook"
        );
    }

    #[test]
    fn holding_a_desktop_session_is_refused_with_the_apps_that_have_sessions() {
        assert_eq!(
            refused(&Refusal::DesktopSessions),
            "claude-desktop has no sessions to hold; only claude-code and codex sessions are held"
        );
    }

    #[test]
    fn the_wake_names_the_current_account() {
        let message = wake(&name("work"));
        assert!(message.starts_with("[hotswap] A usage limit may have interrupted your last turn."));
        assert!(message.contains("Your current account, work, has usage available."));
        assert!(message.ends_with("If nothing was interrupted, end your turn without replying."));
        assert!(!message.contains("  "));
    }

    fn stop(id: &str) -> HeadlessStop {
        HeadlessStop {
            session_id: id.into(),
            cwd: Some("/src/app".to_owned()),
            at: now() - SignedDuration::from_mins(20),
        }
    }

    #[test]
    fn one_headless_stop_names_its_session_and_the_resume_command() {
        let message = headless(&[stop("abc")], &name("work"), now(), &TimeZone::UTC).unwrap();
        assert_eq!(
            message,
            "[hotswap] A headless Claude session you started stopped at a usage limit: abc (in /src/app, at \
             11:40 AM). Your current account, work, has usage available. If its work is unfinished, resume it \
             with `claude -p --resume abc` or run it again."
        );
    }

    #[test]
    fn several_headless_stops_are_listed_with_a_generic_resume_command() {
        let message = headless(&[stop("abc"), stop("def")], &name("work"), now(), &TimeZone::UTC).unwrap();
        assert!(message.contains("\n- abc (in /src/app, at 11:40 AM)\n- def (in /src/app, at 11:40 AM)\n"));
        assert!(message.contains("`claude -p --resume <session id>`"));
    }

    #[test]
    fn a_headless_stop_without_a_folder_names_only_its_time() {
        let stop = HeadlessStop {
            cwd: None,
            ..stop("abc")
        };
        let message = headless(&[stop], &name("work"), now(), &TimeZone::UTC).unwrap();
        assert!(message.contains("usage limit: abc (at 11:40 AM)."), "{message}");
    }

    #[test]
    fn no_headless_stops_means_no_message() {
        assert_eq!(headless(&[], &name("work"), now(), &TimeZone::UTC), None);
    }

    #[test]
    fn a_signed_out_refusal_says_how_to_sign_in_again() {
        let signed_out = |reason, email: Option<&str>| Refusal::SignedOut {
            app: App::Codex,
            name: name("work"),
            reason,
            email: email.map(str::to_owned),
        };
        assert_eq!(
            refused(&signed_out(SignedOutReason::Expired, Some("w@x.com"))),
            "codex: work is signed out (login expired). Run hotswap codex login and sign in as w@x.com."
        );
        assert_eq!(
            refused(&signed_out(SignedOutReason::Rejected, None)),
            "codex: work is signed out (the service rejected it). Run hotswap codex login and sign in that account."
        );
    }

    #[test]
    fn a_new_signed_out_mark_logs_how_to_sign_in_again() {
        assert_eq!(
            signed_out_log(App::ClaudeCode, &name("work"), SignedOutReason::Expired),
            "claude-code: work is signed out (login expired); sign in to it again with hotswap claude-code login"
        );
        assert_eq!(
            signed_out_log(App::Codex, &name("work"), SignedOutReason::LoggedOut),
            "codex: work is signed out (logged out); sign in to it again with hotswap codex login"
        );
    }

    #[test]
    fn the_list_says_an_expired_login_expired_and_any_other_is_signed_out() {
        assert_eq!(signed_out_note(SignedOutReason::Expired), "login expired");
        assert_eq!(signed_out_note(SignedOutReason::Rejected), "signed out");
        assert_eq!(signed_out_note(SignedOutReason::LoggedOut), "signed out");
    }

    #[test]
    fn an_app_that_did_not_quit_is_named() {
        assert_eq!(
            refused(&Refusal::AppDidNotQuit { app: App::Codex }),
            "The Codex app did not quit. Quit it yourself and try again."
        );
    }

    #[test]
    fn next_with_every_other_account_out_says_when_the_first_is_back() {
        let back = now() + SignedDuration::from_mins(90);
        assert_eq!(
            refused(&Refusal::NoAccountWithRoom {
                app: App::ClaudeCode,
                any_signed_out: false,
                first_back: Some(back)
            }),
            "Every other claude-code account is at its usage limit. The first one is back at 1:30 PM."
        );
        assert_eq!(
            refused(&Refusal::NoAccountWithRoom {
                app: App::Codex,
                any_signed_out: true,
                first_back: None
            }),
            "Every other codex account is signed out or at its usage limit."
        );
    }

    #[test]
    fn results_the_log_shares_read_as_specified() {
        assert_eq!(renamed(name("a"), name("b")), "renamed a to b");
        assert_eq!(removed(App::Codex, name("a")), "codex: removed a");
        assert_eq!(signed_in(App::Codex, name("a"), true), "codex: saved a");
        assert_eq!(signed_in(App::Codex, "a", false), "codex: updated a");
    }

    #[test]
    fn debug_status_shows_logging_then_only_the_overrides_that_are_set() {
        let mut debug = DebugSettings::default();
        assert_eq!(debug_status(&debug), ["detailed logging: off"]);
        debug.log = true;
        debug.early_switch = Some(EarlySwitch::Percent(70));
        debug.endpoints = Some(crate::settings::Endpoints {
            chatgpt: Some("http://127.0.0.1:9".into()),
            ..Default::default()
        });
        debug.file_stores = true;
        assert_eq!(
            debug_status(&debug),
            [
                "detailed logging: on",
                "debug.early_switch: 70%",
                "debug.endpoints.chatgpt: http://127.0.0.1:9",
                "debug.file_stores: on",
            ]
        );
    }

    #[test]
    fn a_failed_restore_says_what_to_run() {
        assert_eq!(
            restore_failed(App::Codex, Restore::RestartDaemon),
            "codex: couldn't restart Codex's background daemon. Run codex app-server daemon restart."
        );
        assert_eq!(
            restore_failed(App::ClaudeDesktop, Restore::Reopen),
            "claude-desktop: couldn't reopen the Claude desktop app. Open it yourself."
        );
    }

    #[test]
    fn a_failed_continuation_says_how_to_resume_the_thread() {
        assert_eq!(
            continue_failed("t1"),
            "codex: couldn't continue thread t1. Run codex resume t1."
        );
    }

    #[test]
    fn removing_the_active_login_says_to_switch_first() {
        assert_eq!(
            refused(&Refusal::ActiveLogin {
                app: App::ClaudeCode,
                name: name("work")
            }),
            "claude-code: work is the active login. Switch to another account first."
        );
    }

    #[test]
    fn an_unconfirmed_sign_in_says_to_list_in_a_moment() {
        assert!(sign_in_unconfirmed(App::ClaudeCode).ends_with("Run hotswap claude-code list in a moment."));
    }

    #[test]
    fn a_clients_name_reaches_the_log_without_control_characters_and_cut_short() {
        assert_eq!(
            client_label("example-app\n\u{1b}[31m", "1.2.0"),
            "example-app[31m 1.2.0"
        );
        let long = "x".repeat(100);
        assert_eq!(client_label(&long, "1").len(), CLIENT_LABEL_CHARS + 2);
    }
}
