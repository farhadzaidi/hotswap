//! The fixed texts hotswap shows: wakes, refusals, the daemon's log lines, and the words a result and the
//! log share. `results` turns the API's results into the CLI's text with them.

use std::fmt::Display;

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::model::{AccountName, App, SignedOutReason};
use crate::output::absence_here;
use crate::refusal::Refusal;
use crate::service::SpendFailure;
use crate::session::hook::HeadlessStop;
use crate::settings::{DebugSettings, EarlySwitch};
use crate::switching::Restore;
use crate::switching::new_login::StayReason;
use crate::switching::pick::Skip;
use crate::time::format_time;
use crate::usage::resets::{Banked, Blocker, Kind, Which};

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
            absence_here(*app, Some(problem), true).unwrap_or_else(|| format!("{app}: {problem}"))
        }
        // The problem says what to fix.
        Refusal::SetupProblem { app, problem } => format!("{app}: {problem}"),
        Refusal::NoSuchAccount { app, name } => format!("{app}: {}", no_such_account(name)),
        Refusal::NoSuchKey { app, key } => format!("{app}: no saved account has the key {key}"),
        Refusal::NameTaken { name } => format!("there's already an account named {name}"),
        Refusal::ReservedName { name } => format!("{name} can't be an account's name; pick another"),
        Refusal::SignedOut {
            app,
            name,
            reason,
            email,
        } => {
            let state = match reason {
                SignedOutReason::Expired => format!("{name}'s login expired"),
                SignedOutReason::Rejected | SignedOutReason::LoggedOut => format!("{name} is signed out"),
            };
            let again = sign_in_again(*app);
            match email {
                Some(email) => format!("{app}: {state}; {again} as {email}"),
                None => format!("{app}: {state}; {again}"),
            }
        }
        Refusal::ActiveLogin { app, name } => {
            format!("{app}: {name} is in use; switch away first with hotswap {app} next")
        }
        Refusal::TooFewAccounts { app, saved } => format!("{app}: {}", too_few_accounts(*app, *saved)),
        Refusal::NoAccountWithRoom { app, skipped, .. } => {
            format!(
                "{app}: no other account can take over: {}",
                skip_reasons(skipped, now, tz)
            )
        }
        Refusal::AppDidNotQuit { app } => {
            format!("the {} didn't quit; quit it yourself and try again", app_title(*app))
        }
        Refusal::CannotSaveLogin { app } => format!("{app}: couldn't save the current login, so nothing changed"),
        Refusal::AccountUnconfirmed { app } => sign_in_unconfirmed(app),
        Refusal::ApiKeyLogin => {
            String::from("codex: signed in with an API key; hotswap only switches ChatGPT accounts")
        }
        Refusal::NoCodexLogin => format!(
            "codex login finished without signing in; try again with hotswap {} login",
            App::Codex
        ),
        // The sign-in is gone, and with it which app it was for.
        Refusal::NoSuchSignIn => String::from("the sign-in ended before it finished; start it again"),
        Refusal::Setting(error) => error.to_string(),
        Refusal::DesktopSessions => {
            String::from("claude-desktop has no sessions to hold; only claude-code and codex sessions are held")
        }
        // A reset's refusals are headlines: `reset` prints what to do next under them (`output::reset`).
        Refusal::DesktopResets => String::from("claude-desktop can't spend resets; spend them from claude-code"),
        // A reset's report headline, as `reset list` says it.
        Refusal::NoMatchingAccount { account } => sentence(&no_such_account(account)),
        Refusal::AmbiguousAccount { account } => format!("{account} is saved for claude-code and codex; name the app"),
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
        } => not_usable(name, asked, blockers, banked, now, tz),
        Refusal::ResetRefused { name, answer, reason } => {
            let said = spend_answer(answer);
            // The service's reason is often its answer again, which says nothing new.
            let reason = reason
                .as_deref()
                .map(|reason| reason.replace('_', " "))
                .filter(|reason| *reason != answer.replace('_', " ") && !said.contains(reason.as_str()))
                .map(|reason| format!(" ({reason})"))
                .unwrap_or_default();
            format!("No reset spent on {name}: {said}{reason}")
        }
        Refusal::ResetFailed { app, name, failure } => spend_failed(*app, name, *failure),
    }
}

/// Why the reset asked for can't be spent now, with when it becomes usable.
fn not_usable(
    name: &AccountName,
    asked: &Which,
    blockers: &[Blocker],
    banked: &Banked,
    now: Timestamp,
    tz: &TimeZone,
) -> String {
    let kind = match asked {
        Which::Kind(kind) => Some(*kind),
        Which::Id(id) => banked.held.iter().find(|reset| &reset.id == id).map(|reset| reset.kind),
    };
    let usable_at = banked
        .kinds
        .iter()
        .find(|counted| Some(counted.kind) == kind)
        .and_then(|counted| counted.usable_at);
    let why = blockers
        .iter()
        .map(|&blocker| usable_text(blocker, usable_at, now, tz))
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

/// That no saved account has the name a command gave.
pub(crate) fn no_such_account(name: impl Display) -> String {
    format!("no saved account is named {name}")
}

/// A message as a report's headline, which starts with a capital.
pub(crate) fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// What fixes an account that is signed out or whose login expired: the command that signs in again.
pub fn sign_in_again(app: impl Display) -> String {
    format!("sign in again with hotswap {app} login")
}

/// Too few saved accounts to switch between, `saved` being how many there are, and the command that adds
/// one.
pub fn too_few_accounts(app: App, saved: usize) -> Advice {
    match saved {
        0 => Advice::new("no saved accounts", format!("add one with hotswap {app} login")),
        _ => Advice::new(
            "only one saved account",
            format!("add another with hotswap {app} login"),
        ),
    }
}

/// Why a request to spend a reset failed, and whether the reset may have been spent all the same.
fn spend_failed(app: App, name: &AccountName, failure: SpendFailure) -> String {
    let service = app.service().name();
    match failure {
        SpendFailure::Rejected => format!(
            "{service} refused {name}'s login, so no reset was spent; {}",
            sign_in_again(app)
        ),
        SpendFailure::RateLimited => {
            format!("{service} asked hotswap to slow down, so no reset was spent on {name}; try again in a few minutes")
        }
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

/// When a banked reset that can't be used now becomes usable, in the words the list, `reset list`, and the
/// refusals share. `usable_at` is when the weekly window frees the resets it holds, when that is known.
pub(crate) fn usable_text(blocker: Blocker, usable_at: Option<Timestamp>, now: Timestamp, tz: &TimeZone) -> String {
    match blocker {
        Blocker::Cooldown => String::from("usable in a few minutes"),
        Blocker::BlockedWeekly => usable_at.map_or_else(
            || String::from("usable after the weekly reset"),
            |at| format!("usable {}", format_time(at, now, tz)),
        ),
        Blocker::NeedsLimit => String::from("usable at a limit"),
        Blocker::NotApplicable => String::from("Codex: not applicable now"),
        Blocker::Other => String::from("not usable now"),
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

/// What a login whose refresh token ran out says, wherever it shows.
const LOGIN_EXPIRED: &str = "login expired";

/// Why a login is marked signed out, as the log says it.
pub fn signed_out_reason(app: App, reason: SignedOutReason) -> String {
    match reason {
        SignedOutReason::Rejected => format!("{} rejected it", app.service().name()),
        SignedOutReason::Expired => String::from(LOGIN_EXPIRED),
        SignedOutReason::LoggedOut => String::from("logged out"),
    }
}

/// What `list` shows for a signed-out login: the reason when it is that the login expired, else that it is
/// signed out.
pub fn signed_out_note(reason: SignedOutReason) -> &'static str {
    match reason {
        SignedOutReason::Expired => LOGIN_EXPIRED,
        SignedOutReason::Rejected | SignedOutReason::LoggedOut => "signed out",
    }
}

/// The log line for a new signed-out mark.
pub fn signed_out_log(app: App, name: &AccountName, reason: SignedOutReason) -> String {
    format!(
        "{app}: {name} is signed out ({}); {}",
        signed_out_reason(app, reason),
        sign_in_again(app)
    )
}

fn app_title(app: App) -> &'static str {
    match app {
        App::ClaudeCode => "Claude Code",
        App::ClaudeDesktop => "Claude desktop app",
        App::Codex => "Codex app",
    }
}

/// Why hotswap can't switch to each account, the accounts with the same reason together, in the order they
/// first come: `a is signed out (login expired) · b, c are out until Tue 10 AM`.
pub fn skip_reasons(skipped: &[(AccountName, Skip)], now: Timestamp, tz: &TimeZone) -> String {
    let mut reasons: Vec<(String, Vec<&str>)> = Vec::new();
    for (name, skip) in skipped {
        let reason = match skip {
            Skip::SignedOut(SignedOutReason::Expired) => format!("signed out ({LOGIN_EXPIRED})"),
            Skip::SignedOut(_) => String::from("signed out"),
            Skip::Out { back_at: Some(back) } => format!("out until {}", format_time(*back, now, tz)),
            Skip::Out { back_at: None } => String::from("out"),
        };
        match reasons.iter_mut().find(|(said, _)| *said == reason) {
            Some((_, names)) => names.push(name.as_str()),
            None => reasons.push((reason, vec![name.as_str()])),
        }
    }
    reasons
        .iter()
        .map(|(reason, names)| {
            let verb = if names.len() == 1 { "is" } else { "are" };
            format!("{} {verb} {reason}", names.join(", "))
        })
        .collect::<Vec<_>>()
        .join(" · ")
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
        "{app}: the sign-in worked, but hotswap can't tell which account it is yet; check again in a moment with hotswap {app} list"
    )
}

/// The warning when bringing something back after a switch failed, with what to run.
pub fn restore_failed(app: App, restore: Restore) -> String {
    match restore {
        // The app's own name says which app it is.
        Restore::Reopen => format!("couldn't reopen the {}; open it yourself", app_title(app)),
        Restore::RestartDaemon => String::from(
            "codex: couldn't restart Codex's background process; restart it with codex app-server daemon restart",
        ),
    }
}

/// The log line when a Codex thread couldn't be continued, with what to run instead.
pub fn continue_failed(thread: &str) -> String {
    format!("codex: couldn't continue thread {thread}; continue it with codex resume {thread}")
}

/// A failure the user can't fix from the message alone. The log has the details, and a client that knows
/// where the log is adds that (`see_log`).
pub fn failed(what: &str) -> String {
    format!("couldn't {what}")
}

/// A failure whose details are in the log, with where the log is.
pub fn see_log(failure: &str, log: &str) -> String {
    format!("{failure}; the log says why: {log}")
}

/// Something wrong, and what fixes it. A one-line message joins them with `; `, and `doctor` puts the fix on
/// its own line under the problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advice {
    pub problem: String,
    pub fix: String,
}

impl Advice {
    pub fn new(problem: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            problem: problem.into(),
            fix: fix.into(),
        }
    }
}

impl Display for Advice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}; {}", self.problem, self.fix)
    }
}

/// The daemon is another build of hotswap than the command, which can't count on what it answers. Every
/// way a client finds that out says this.
pub fn daemon_other_version() -> Advice {
    Advice::new(
        "the daemon is a different hotswap version",
        "restart it with hotswap install",
    )
}

/// Linux without systemd, as in most containers: no service manager to run the background service, which
/// keeps hotswap switching. `install` fails with this and `doctor` reports it.
pub const NO_SYSTEMD: &str = "this system has no systemd user service manager (no systemctl), so hotswap \
     can't keep switching in the background; hotswap needs systemd and doesn't fit a system without it";

/// The refusal to load state written by a newer hotswap.
pub fn state_too_new(version: u32) -> String {
    format!(
        "hotswap's state was written by a newer hotswap (state version {version}); update hotswap with tools/install.sh"
    )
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

/// The command that keeps `user`'s services running while they are logged out, which only root may run.
pub(crate) fn enable_linger(user: &str) -> String {
    format!("sudo loginctl enable-linger {user}")
}

/// How to approve hotswap's Codex hook, which Codex runs only once approved.
pub(crate) fn approve_codex_hook() -> &'static str {
    "start codex and accept the prompt, or type /hooks"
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

    fn name(s: &str) -> AccountName {
        AccountName::new(s).unwrap()
    }

    fn refused(refusal: &Refusal) -> String {
        super::refusal(refusal, now(), &TimeZone::UTC)
    }

    #[test]
    fn a_sign_in_to_an_out_account_says_when_it_is_back_and_what_hotswap_did() {
        let back = Some(now() + SignedDuration::from_mins(100));
        let said = |back, follow_up| signed_in_out(App::ClaudeCode, "spare", back, follow_up, now(), &TimeZone::UTC);
        assert_eq!(
            said(back, OutFollowUp::Switched { to: "work" }),
            "claude-code: spare is out until 1:40 PM, so hotswap switched to work"
        );
        assert_eq!(
            said(back, OutFollowUp::Stayed(StayReason::NoAccountWithRoom)),
            "claude-code: spare is out until 1:40 PM, and no other account has room, so hotswap stays on it"
        );
        assert_eq!(
            said(None, OutFollowUp::Stayed(StayReason::AutoSwapOff)),
            "claude-code: spare is out, and auto-swap is off, so hotswap stays on it"
        );
        assert_eq!(
            said(back, OutFollowUp::SwitchFailed { message: "it broke" }),
            "claude-code: spare is out until 1:40 PM, and hotswap couldn't switch to another account: it broke"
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
            "claude-code: ANTHROPIC_API_KEY is set, so Claude Code ignores your saved accounts; unset it to let \
             hotswap switch Claude Code"
        );
        let unreadable = Refusal::SetupProblem {
            app: App::Codex,
            problem: SetupProblem::Unreadable("couldn't read config.toml".into()),
        };
        assert_eq!(refused(&unreadable), "codex: couldn't read config.toml");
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
            "there's already an account named work"
        );
        assert_eq!(
            refused(&Refusal::TooFewAccounts {
                app: App::ClaudeCode,
                saved: 1
            }),
            "claude-code: only one saved account; add another with hotswap claude-code login"
        );
        assert_eq!(
            refused(&Refusal::TooFewAccounts {
                app: App::Codex,
                saved: 0
            }),
            "codex: no saved accounts; add one with hotswap codex login"
        );
        assert_eq!(
            refused(&Refusal::ActiveLogin {
                app: App::Codex,
                name: name("spare")
            }),
            "codex: spare is in use; switch away first with hotswap codex next"
        );
    }

    #[test]
    fn refusals_about_banked_resets_are_headlines_that_say_why_nothing_was_spent() {
        let work = name("work");
        for (refusal, expected) in [
            (
                Refusal::DesktopResets,
                "claude-desktop can't spend resets; spend them from claude-code",
            ),
            (
                Refusal::NoMatchingAccount {
                    account: "nobody".into(),
                },
                "No saved account is named nobody",
            ),
            (
                Refusal::AmbiguousAccount { account: "work".into() },
                "work is saved for claude-code and codex; name the app",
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
                "No reset spent on work: the account isn't at a limit that reset clears",
            ),
            (
                Refusal::ResetRefused {
                    name: work.clone(),
                    answer: "ineligible".into(),
                    reason: Some("plan_not_eligible".into()),
                },
                "No reset spent on work: the account can't spend it (plan not eligible)",
            ),
            (
                Refusal::ResetFailed {
                    app: App::ClaudeCode,
                    name: work.clone(),
                    failure: SpendFailure::Unsure,
                },
                "The request to spend work's reset failed, and the reset may have been spent",
            ),
            (
                Refusal::ResetFailed {
                    app: App::ClaudeCode,
                    name: work.clone(),
                    failure: SpendFailure::RateLimited,
                },
                "Anthropic asked hotswap to slow down, so no reset was spent on work; try again in a few minutes",
            ),
            (
                Refusal::ResetFailed {
                    app: App::Codex,
                    name: work.clone(),
                    failure: SpendFailure::Rejected,
                },
                "OpenAI refused work's login, so no reset was spent; sign in again with hotswap codex login",
            ),
            (
                Refusal::ReservedName { name: name("list") },
                "list can't be an account's name; pick another",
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
                usable_at: None,
            }],
            ..Banked::default()
        };
        let weekly = Banked {
            count: 1,
            kinds: vec![crate::usage::resets::KindCount {
                kind: Kind::Fable,
                count: 1,
                usable: 0,
                blockers: vec![Blocker::BlockedWeekly],
                usable_at: Some(now() + SignedDuration::from_hours(26)),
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
                "work's full reset can't be used now (usable in a few minutes)",
            ),
            (
                Refusal::ResetNotUsable {
                    name: work.clone(),
                    asked: kind(Kind::Full),
                    blockers: vec![Blocker::Cooldown],
                    banked: Box::new(held(2)),
                },
                "work's full resets can't be used now (usable in a few minutes)",
            ),
            (
                Refusal::ResetNotUsable {
                    name: work.clone(),
                    asked: Which::Id("g1".into()),
                    blockers: vec![Blocker::NeedsLimit],
                    banked: Box::new(held(1)),
                },
                "work's reset g1 can't be used now (usable at a limit)",
            ),
            (
                Refusal::ResetNotUsable {
                    name: work.clone(),
                    asked: kind(Kind::Fable),
                    blockers: vec![Blocker::BlockedWeekly],
                    banked: Box::new(weekly),
                },
                "work's Fable reset can't be used now (usable Sun 2 PM)",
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
            "claude-desktop: couldn't save the current login, so nothing changed"
        );
        assert_eq!(
            refused(&Refusal::AccountUnconfirmed { app: App::Codex }),
            sign_in_unconfirmed(App::Codex)
        );
        assert_eq!(
            refused(&Refusal::ApiKeyLogin),
            "codex: signed in with an API key; hotswap only switches ChatGPT accounts"
        );
        assert_eq!(
            refused(&Refusal::NoCodexLogin),
            "codex login finished without signing in; try again with hotswap codex login"
        );
        assert_eq!(
            refused(&Refusal::NoSuchSignIn),
            "the sign-in ended before it finished; start it again"
        );
    }

    #[test]
    fn refusals_about_settings_say_what_to_do() {
        assert_eq!(
            refused(&Refusal::Setting(SettingsError::NoAutoSwap(App::ClaudeDesktop))),
            "claude-desktop has no auto-swap; switch it by hand with hotswap claude-desktop next"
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
            "codex: work's login expired; sign in again with hotswap codex login as w@x.com"
        );
        assert_eq!(
            refused(&signed_out(SignedOutReason::Rejected, None)),
            "codex: work is signed out; sign in again with hotswap codex login"
        );
    }

    #[test]
    fn a_new_signed_out_mark_logs_how_to_sign_in_again() {
        assert_eq!(
            signed_out_log(App::ClaudeCode, &name("work"), SignedOutReason::Expired),
            "claude-code: work is signed out (login expired); sign in again with hotswap claude-code login"
        );
        assert_eq!(
            signed_out_log(App::Codex, &name("work"), SignedOutReason::LoggedOut),
            "codex: work is signed out (logged out); sign in again with hotswap codex login"
        );
        assert_eq!(
            signed_out_log(App::Codex, &name("work"), SignedOutReason::Rejected),
            "codex: work is signed out (OpenAI rejected it); sign in again with hotswap codex login"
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
            "the Codex app didn't quit; quit it yourself and try again"
        );
    }

    #[test]
    fn next_with_no_other_account_with_room_says_why_for_each_with_shared_reasons_together() {
        let back = now() + SignedDuration::from_mins(90);
        let skipped = vec![
            (name("a"), Skip::SignedOut(SignedOutReason::Expired)),
            (name("b"), Skip::Out { back_at: Some(back) }),
            (name("c"), Skip::Out { back_at: Some(back) }),
            (name("d"), Skip::SignedOut(SignedOutReason::Rejected)),
            (name("e"), Skip::Out { back_at: None }),
        ];
        assert_eq!(
            refused(&Refusal::NoAccountWithRoom {
                app: App::ClaudeCode,
                skipped,
                first_back: Some(back)
            }),
            "claude-code: no other account can take over: a is signed out (login expired) · b, c are out until \
             1:30 PM · d is signed out · e is out"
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
            "codex: couldn't restart Codex's background process; restart it with codex app-server daemon restart"
        );
        assert_eq!(
            restore_failed(App::ClaudeDesktop, Restore::Reopen),
            "couldn't reopen the Claude desktop app; open it yourself"
        );
    }

    #[test]
    fn a_failed_continuation_says_how_to_resume_the_thread() {
        assert_eq!(
            continue_failed("t1"),
            "codex: couldn't continue thread t1; continue it with codex resume t1"
        );
    }

    #[test]
    fn removing_the_active_login_says_to_switch_first() {
        assert_eq!(
            refused(&Refusal::ActiveLogin {
                app: App::ClaudeCode,
                name: name("work")
            }),
            "claude-code: work is in use; switch away first with hotswap claude-code next"
        );
    }

    #[test]
    fn an_unconfirmed_sign_in_says_to_list_in_a_moment() {
        assert!(
            sign_in_unconfirmed(App::ClaudeCode).ends_with("; check again in a moment with hotswap claude-code list")
        );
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
