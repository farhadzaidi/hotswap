//! `doctor`'s report: from facts gathered by the command and the daemon to sections of `✓`, `!`, and `✗`
//! lines, each problem with what fixes it under it, and a count of the problems at the end.

use hotswap_protocol::accounts::{AccountId, ActiveAccount, AppEntry};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Map, Value};

use crate::login::EXPIRY_WARNING;
use crate::model::{self, AccountKey, App, SignedOutReason};
use crate::output::checklist::{self, DETAIL_INDENT, Mark};
use crate::output::messages::{self, Advice};
use crate::output::style::Style;
use crate::output::{Absence, absence, absence_judged_here, product_name};
use crate::settings::DebugSettings;
use crate::setup::account_moves;
use crate::setup::hook_files::HookCheck;
use crate::setup::{ServiceState, SetupProblem};
use crate::time::format_date;
use crate::time::shift;

/// Information lines up with a marked line's text.
const INFO_INDENT: &str = "    ";

/// The command that writes the hooks and restarts the daemon, which fixes most setup problems.
const INSTALL: &str = "hotswap install";

/// What Claude Code says when a session's login changed under it, which a switch must not cause.
const SESSION_STOPS: &str = "a switch can stop sessions with \"This session belongs to another account\"";

/// One line of the report: a check that passed, warns, or failed, or information without a mark, with what
/// fixes it on the lines under it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Check {
    /// `None` for information.
    level: Option<Mark>,
    text: String,
    fix: Vec<String>,
}

impl Check {
    fn new(level: Option<Mark>, text: impl Into<String>) -> Self {
        Self {
            level,
            text: text.into(),
            fix: Vec::new(),
        }
    }

    fn fix(mut self, fix: impl Into<String>) -> Self {
        self.fix.push(fix.into());
        self
    }
}

fn pass(text: impl Into<String>) -> Check {
    Check::new(Some(Mark::Pass), text)
}

fn info(text: impl Into<String>) -> Check {
    Check::new(None, text)
}

fn warn(text: impl Into<String>) -> Check {
    Check::new(Some(Mark::Warn), text)
}

fn fail(text: impl Into<String>) -> Check {
    Check::new(Some(Mark::Fail), text)
}

impl From<Advice> for Check {
    /// A problem that fails, and what fixes it.
    fn from(advice: Advice) -> Self {
        fail(advice.problem).fix(advice.fix)
    }
}

/// One heading and its checks. An app absent here is a heading alone, which says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    title: String,
    checks: Vec<Check>,
}

/// The sections as lines: each heading, a blank line, and its checks indented under it, with a blank line
/// between sections; then how many checks failed.
pub fn render(sections: &[Section]) -> Vec<String> {
    let mut lines = Vec::new();
    for section in sections {
        lines.push(section.title.clone());
        if !section.checks.is_empty() {
            lines.push(String::new());
        }
        for check in &section.checks {
            lines.push(match check.level {
                Some(mark) => checklist::line(mark, &check.text, Style::Plain),
                None => format!("{INFO_INDENT}{}", check.text),
            });
            lines.extend(check.fix.iter().map(|fix| format!("{DETAIL_INDENT}{fix}")));
        }
        lines.push(String::new());
    }
    lines.push(match problems(sections) {
        0 => String::from("No problems."),
        1 => String::from("1 problem."),
        count => format!("{count} problems."),
    });
    lines
}

/// How many checks failed.
fn problems(sections: &[Section]) -> usize {
    sections
        .iter()
        .flat_map(|section| &section.checks)
        .filter(|check| check.level == Some(Mark::Fail))
        .count()
}

/// Whether no check failed; `doctor` exits 1 otherwise.
pub fn passed(sections: &[Section]) -> bool {
    problems(sections) == 0
}

/// What the command finds out about hotswap itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotswapFacts {
    /// This build's version.
    pub version: String,
    /// The OS and CPU, as Rust names them: `macos`, `aarch64`.
    pub os: &'static str,
    pub arch: &'static str,
    /// Where this hotswap is, as the hooks name it, or why it can't be named there.
    pub program: Result<ProgramFacts, String>,
    pub daemon: Daemon,
    pub service: ServiceState,
    /// The vault key is a file in hotswap's folder store rather than in the OS's password store.
    pub key_in_folder_store: bool,
    /// hotswap's data folder, as shown, which holds the folder store.
    pub data_folder: String,
    /// The debug settings, or why `settings.json` didn't load.
    pub debug: Result<DebugSettings, String>,
}

/// Where this hotswap is: the path `install` writes in the hooks, run from here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramFacts {
    /// The path, as shown.
    pub path: String,
    /// Its folder, as shown.
    pub folder: String,
    pub on_path: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Daemon {
    /// It runs this build.
    Running,
    NotRunning,
    /// It speaks another API version, lacks a request this build sends, or answers something this build
    /// can't read.
    OtherVersion,
    /// It serves this build, but is another build of hotswap, with this version.
    OtherBuild(String),
    Unreachable(String),
}

/// What the command finds out about one app, beside what the daemon reports.
#[derive(Debug, Clone, PartialEq)]
pub struct AppFacts {
    pub app: App,
    pub version: Version,
    /// The app's setup problem as this command judges it without the daemon, which only the desktop app's
    /// place gives. It says whether the app is absent when no daemon reports.
    pub setup_here: Option<SetupProblem>,
    /// The app's hook file; not applicable to an app without hooks.
    pub hooks: Fact<HookFacts>,
    /// The daemon's report, or `None` when no daemon answered.
    pub accounts: Option<AppReport>,
    /// Claude Code's `~/.claude.json`, which approves the session moves between saved accounts; not
    /// applicable to the other apps.
    pub claude_config: Fact<ClaudeJson>,
}

/// Claude Code's `~/.claude.json` as found; a missing file reads as empty.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeJson {
    pub file: String,
    pub config: Map<String, Value>,
}

/// The app's `--version` line, as its command gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Version {
    /// The app has no command to ask, as the desktop app hasn't.
    NoCommand,
    /// None of the places the command is looked for has it, so it isn't installed.
    NotFound,
    /// The command is there but gave no version: what was run, and what went wrong.
    Unknown(String),
    Known(String),
}

/// Something the command finds out: not applicable to what it asks about, unknown with the reason, or
/// known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fact<T> {
    NotApplicable,
    Unknown(String),
    Known(T),
}

impl<T> From<Result<T, String>> for Fact<T> {
    fn from(result: Result<T, String>) -> Self {
        match result {
            Ok(value) => Fact::Known(value),
            Err(reason) => Fact::Unknown(reason),
        }
    }
}

/// An app's hook file, as found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookFacts {
    pub file: String,
    pub check: HookCheck,
    /// Claude Code's `disableAllHooks`.
    pub all_disabled: bool,
    /// Whether Codex has approved the hook; `None` for an app that needs no approval.
    pub approved: Option<bool>,
    /// Whether Claude Code's settings turn its session-account dialog off; `None` for the other apps.
    pub dialog_off: Option<bool>,
}

/// What the daemon reports about one app: its entry in the accounts snapshot, with its setup problem,
/// and the saved logins whose unexpired token belongs to another account, or why the daemon couldn't
/// check them.
#[derive(Debug, Clone, PartialEq)]
pub struct AppReport {
    pub entry: AppEntry,
    pub misfiled: Result<Vec<AccountId>, String>,
}

/// The `hotswap` section. What passes and only says how hotswap works inside goes unsaid.
pub fn hotswap_section(facts: &HotswapFacts) -> Section {
    let mut checks = Vec::new();
    checks.push(match &facts.program {
        Ok(ProgramFacts {
            path, on_path: true, ..
        }) => pass(format!("installed at {path}")),
        Ok(ProgramFacts { folder, .. }) => {
            warn(format!("{folder} isn't on your PATH, so typing hotswap won't find it"))
                .fix(format!("add {folder} to PATH in your shell's profile"))
        }
        Err(error) => fail(error.clone()),
    });
    let starts_at_login = facts.service == ServiceState::Installed { loaded: true };
    match &facts.daemon {
        Daemon::Running if starts_at_login => checks.push(pass("running, and starts at login")),
        Daemon::Running => checks.push(pass("running")),
        Daemon::NotRunning => {
            checks.push(fail("the daemon isn't running, so nothing switches").fix("start it with hotswap list"));
        }
        Daemon::OtherVersion => checks.push(messages::daemon_other_version().into()),
        // It still serves this build, so it only warns.
        Daemon::OtherBuild(_) => {
            let advice = messages::daemon_other_version();
            checks.push(warn(advice.problem).fix(advice.fix));
        }
        Daemon::Unreachable(error) => checks.push(fail(format!("couldn't reach the daemon: {error}"))),
    }
    match facts.service {
        // Said with the daemon above when it runs.
        ServiceState::Installed { loaded: true } if facts.daemon == Daemon::Running => {}
        ServiceState::Installed { loaded: true } => checks.push(pass("starts at login")),
        ServiceState::Installed { loaded: false } => checks.push(
            warn("hotswap is set to start at login, but the service isn't loaded")
                .fix(format!("reload it with {INSTALL}")),
        ),
        ServiceState::NotInstalled => {
            checks.push(warn("hotswap won't start at login").fix(format!("set that up with {INSTALL}")));
        }
        ServiceState::OtherHome => checks.push(warn(
            "the background service starts hotswap for another HOTSWAP_HOME, not this one",
        )),
        ServiceState::Unsupported => {
            checks.push(warn(
                "hotswap can't start at login on this OS yet; any hotswap command starts it",
            ));
        }
        // `install` refuses this system, so it fails here as well.
        ServiceState::NoServiceManager => checks.push(fail(messages::NO_SYSTEMD)),
    }
    // With `file_stores` on, the key is there by choice, and the debug overrides below say so.
    let file_stores = facts.debug.as_ref().is_ok_and(|debug| debug.file_stores);
    if facts.key_in_folder_store && !file_stores {
        checks.push(warn(format!(
            "no system password store, so hotswap's encryption key is kept in a file in {}",
            facts.data_folder
        )));
    }
    match &facts.debug {
        Err(error) => checks.push(fail(error.clone())),
        Ok(debug) => {
            // Chosen by the user, so it is information rather than a warning.
            if debug.log {
                checks.push(info("detailed logging is on; turn it off with hotswap debug off"));
            }
            if debug.has_overrides() {
                checks.push(Check {
                    fix: messages::debug_status(debug).split_off(1),
                    ..warn("debug overrides are set in settings.json:")
                });
            }
        }
    }
    Section {
        title: format!("hotswap {} · {} {}", facts.version, os_name(facts.os), facts.arch),
        checks,
    }
}

/// One app's section, or `None` for an app this OS can't have, which has nothing to show.
pub fn app_section(facts: &AppFacts, now: Timestamp, tz: &TimeZone) -> Option<Section> {
    let app = facts.app;
    let problem = facts
        .accounts
        .as_ref()
        .and_then(|report| report.entry.setup_problem.as_ref());
    let command_found = facts.version != Version::NotFound;
    // Without a daemon, the desktop app's place as read here says whether it is absent.
    let words_here = facts.setup_here.as_ref().map(ToString::to_string);
    let absent: Option<Absence<'_>> = match &facts.accounts {
        Some(_) => absence(app, problem, command_found),
        None => absence_judged_here(app, facts.setup_here.as_ref(), words_here.as_deref(), command_found),
    };
    // An app that isn't here is no fault, and its hooks and logins don't matter until it is.
    if let Some(absent) = absent {
        return absent.heading(app).map(|title| Section {
            title,
            checks: Vec::new(),
        });
    }
    let name = product_name(app);
    let mut checks = Vec::new();
    // The problem's own words say what fixes it.
    if let Some(problem) = problem {
        checks.push(fail(problem.message.clone()));
    }
    let title = match &facts.version {
        Version::Known(version) => format!("{name} {}", version_number(version)),
        Version::Unknown(error) => {
            checks.push(warn(format!("couldn't read {name}'s version ({error})")));
            name.to_owned()
        }
        // An app without its command is absent, which the heading said above instead.
        Version::NotFound | Version::NoCommand => name.to_owned(),
    };
    let mut sessions_can_stop = false;
    match &facts.hooks {
        Fact::Known(hooks) => {
            hook_checks(app, hooks, &mut checks);
            sessions_can_stop |= hooks.dialog_off == Some(false);
        }
        Fact::Unknown(error) => checks.push(fail(error.clone())),
        Fact::NotApplicable => {}
    }
    // Without a daemon the accounts are unknown, which the daemon's own line says.
    if let Some(report) = &facts.accounts {
        account_checks(app, report, now, tz, &mut checks);
        sessions_can_stop |= move_checks(&facts.claude_config, &report.entry, &mut checks);
    }
    // Two checks guard against this, and one install fixes both, so it is said once.
    if sessions_can_stop {
        checks.push(fail(SESSION_STOPS).fix(format!("fix it with {INSTALL}")));
    }
    Some(Section { title, checks })
}

/// The version number in an app's `--version` line, such as `2.1.0` in `2.1.0 (Claude Code)` or in
/// `codex-cli 0.50.0`: its first word that starts with a digit, or the whole line when none does.
fn version_number(line: &str) -> &str {
    line.split_whitespace()
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(line)
}

/// The checks of the app's hook file: whether hotswap's hooks are there, current, and run.
fn hook_checks(app: App, hooks: &HookFacts, checks: &mut Vec<Check>) {
    let name = product_name(app);
    let missing = hooks.check.missing();
    let outdated = hooks.check.outdated();
    let total = hooks.check.events.len();
    if hooks.all_disabled {
        checks.push(
            fail(format!(
                "disableAllHooks is on in {}, so hotswap can't switch on its own",
                hooks.file
            ))
            .fix("turn it off there"),
        );
    }
    if !missing.is_empty() {
        let which = match (missing.len(), total) {
            (_, 1) => "hotswap's hook is missing",
            (count, _) if count == total => "hotswap's hooks are missing",
            _ => "one of hotswap's hooks is missing",
        };
        let them = if total == 1 { "it" } else { "them" };
        checks.push(
            fail(format!("{which}, so {name} won't switch on its own")).fix(format!("add {them} with {INSTALL}")),
        );
    }
    if !outdated.is_empty() {
        let (which, them) = if total == 1 {
            ("hotswap's hook is out of date", "it")
        } else {
            ("hotswap's hooks are out of date", "them")
        };
        checks.push(fail(which).fix(format!("update {them} with {INSTALL}")));
    }
    // An approval matters only for a hook that is there.
    let unapproved = hooks.approved == Some(false) && missing.is_empty();
    if unapproved {
        checks.push(
            fail(format!(
                "{name} hasn't approved hotswap's hook, so {name} won't switch on its own"
            ))
            .fix(format!("approve it: {}", messages::approve_codex_hook())),
        );
    }
    if hooks.check.is_current() && !hooks.all_disabled && !unapproved {
        checks.push(pass("hooks installed"));
    }
}

fn account_checks(app: App, report: &AppReport, now: Timestamp, tz: &TimeZone, checks: &mut Vec<Check>) {
    let entry = &report.entry;
    let saved = entry.accounts.len();
    match (&entry.active, saved) {
        (_, 0 | 1) => {
            let advice = messages::too_few_accounts(app, saved);
            checks.push(warn(format!("{}, so there's nothing to switch to", advice.problem)).fix(advice.fix));
        }
        (ActiveAccount::Saved(account), count) => {
            checks.push(pass(format!("{count} saved accounts, using {}", account.name)));
        }
        (_, count) => checks.push(pass(format!("{count} saved accounts"))),
    }
    match &entry.active {
        ActiveAccount::Saved(_) => {}
        ActiveAccount::None => checks.push(warn("not logged in").fix(format!("sign in with hotswap {app} login"))),
        ActiveAccount::Unsaved | ActiveAccount::Other => checks.push(
            fail("hotswap can't tell which account is signed in, so it won't switch away from it")
                .fix(format!("check again in a minute with hotswap {app} list")),
        ),
    }
    if entry.chat_signed_out {
        checks.push(warn("chat is signed out in the desktop app").fix("sign in to chat in the app"));
    }
    // Nothing the user does fixes it, and the log names the files, so it only informs.
    match entry.threadless_rollouts {
        0 => {}
        1 => checks.push(info(
            "couldn't tell which thread 1 rollout belongs to, so auto-swap at a usage limit may miss it; the log names it",
        )),
        count => checks.push(info(format!(
            "couldn't tell which threads {count} rollouts belong to, so auto-swap at a usage limit may miss them; the log names them"
        ))),
    }
    // Only Claude Code's saved logins are checked for the account they belong to.
    if let Err(reason) = &report.misfiled
        && app == App::ClaudeCode
    {
        checks.push(warn(format!(
            "{reason}, so a login saved under the wrong account would go unnoticed"
        )));
    }
    let misfiled = report.misfiled.as_deref().unwrap_or_default();
    for account in &entry.accounts {
        let name = &account.name;
        let again = messages::sign_in_again(app);
        if misfiled.iter().any(|misfiled| misfiled.key == account.key) {
            checks.push(
                fail(format!("{name}'s saved login is for a different account"))
                    .fix(format!("remove it with hotswap {app} remove {name}, then {again}")),
            );
        }
        if let Some(mark) = &account.signed_out {
            // A reason from a newer daemon reads as signed out.
            let expired = model::SignedOutReason::try_from(mark.reason) == Ok(SignedOutReason::Expired);
            let state = if expired {
                format!("{name}'s login expired")
            } else {
                format!("{name} is signed out")
            };
            checks.push(fail(state).fix(again));
        } else if let Some(at) = account.expires_at.map(Timestamp::from) {
            let date = format_date(at, tz);
            if at <= now {
                checks.push(fail(format!("{name}'s login expired on {date}")).fix(again));
            } else if at <= shift(now, EXPIRY_WARNING) {
                // A renewal that failed matters only once the expiry is near; its reason says why it's near.
                let renewal = account
                    .renewal_failed
                    .as_ref()
                    .map(|failed| format!(", and hotswap couldn't renew it ({})", failed.reason))
                    .unwrap_or_default();
                checks.push(
                    warn(format!("{name}'s login expires {date}{renewal}"))
                        .fix(format!("sign in again before then with hotswap {app} login")),
                );
            }
        }
    }
}

/// Whether Claude Code's config fails to approve a session move between the saved accounts, which matters
/// once there are two. The caller says what that causes; this adds the other findings.
fn move_checks(config: &Fact<ClaudeJson>, entry: &AppEntry, checks: &mut Vec<Check>) -> bool {
    let config = match config {
        Fact::Known(config) => config,
        Fact::Unknown(error) => {
            checks.push(fail(error.clone()));
            return false;
        }
        Fact::NotApplicable => return false,
    };
    if entry.accounts.len() < 2 {
        return false;
    }
    let keys: Vec<AccountKey> = entry
        .accounts
        .iter()
        .map(|account| AccountKey::from(account.key.clone()))
        .collect();
    let gaps = account_moves::gaps(&config.config, &keys);
    if gaps.unnamed > 0 {
        let names = if gaps.unnamed == 1 {
            String::from("1 saved account's name")
        } else {
            format!("{} saved accounts' names", gaps.unnamed)
        };
        checks.push(warn(format!("Claude Code can't show {names}")).fix(format!("fix it with {INSTALL}")));
    }
    gaps.unapproved > 0
}

fn os_name(os: &str) -> &str {
    match os {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use hotswap_protocol::accounts::{
        self as api, AccountEntry, RenewalFailed, SetupProblemCode, SignedOut, SignedOutReason, Usage,
    };
    use jiff::SignedDuration;

    use super::*;
    use crate::setup::hook_files::EventState;
    use crate::testing::api::entry;
    use crate::testing::now;

    fn healthy() -> HotswapFacts {
        HotswapFacts {
            version: String::from("0.1.0"),
            os: "linux",
            arch: "x86_64",
            program: Ok(ProgramFacts {
                path: String::from("~/.local/bin/hotswap"),
                folder: String::from("~/.local/bin"),
                on_path: true,
            }),
            daemon: Daemon::Running,
            service: ServiceState::Installed { loaded: true },
            key_in_folder_store: false,
            data_folder: String::from("~/.local/share/hotswap"),
            debug: Ok(DebugSettings::default()),
        }
    }

    /// The section's lines, without the count at the end.
    fn lines(section: &Section) -> Vec<String> {
        let mut lines = render(std::slice::from_ref(section));
        lines.truncate(lines.len() - 2);
        lines
    }

    /// The hotswap section's checks, after its heading and the blank line.
    fn hotswap_checks(facts: &HotswapFacts) -> Vec<String> {
        lines(&hotswap_section(facts)).split_off(2)
    }

    fn login(name: &str) -> AccountEntry {
        AccountEntry {
            key: format!("key-{name}"),
            name: name.to_owned(),
            email: None,
            in_use: false,
            expires_at: None,
            signed_out: None,
            renewal_failed: None,
            usage: Usage::Unknown {
                rate_limited_until: None,
            },
        }
    }

    fn saved(name: &str) -> ActiveAccount {
        ActiveAccount::Saved(AccountId {
            key: format!("key-{name}"),
            name: name.to_owned(),
        })
    }

    /// The daemon's report for an app with this active login and these saved logins.
    fn report(app: App, active: ActiveAccount, logins: Vec<AccountEntry>) -> AppReport {
        AppReport {
            entry: AppEntry {
                active,
                ..entry(app.into(), logins)
            },
            misfiled: Ok(vec![]),
        }
    }

    fn app_facts(app: App, report: AppReport) -> AppFacts {
        AppFacts {
            app,
            version: Version::NoCommand,
            setup_here: None,
            hooks: Fact::NotApplicable,
            accounts: Some(report),
            claude_config: Fact::NotApplicable,
        }
    }

    fn section(facts: &AppFacts) -> Section {
        app_section(facts, now(), &TimeZone::UTC).unwrap()
    }

    fn hook_facts(file: &str, events: Vec<(&'static str, EventState)>, approved: Option<bool>) -> HookFacts {
        HookFacts {
            file: file.to_owned(),
            check: HookCheck { events, stray: vec![] },
            all_disabled: false,
            approved,
            dialog_off: None,
        }
    }

    #[test]
    fn a_healthy_hotswap_says_its_version_where_it_is_and_that_it_runs() {
        let section = hotswap_section(&healthy());
        assert_eq!(
            lines(&section),
            [
                "hotswap 0.1.0 · Linux x86_64",
                "",
                "  ✓ installed at ~/.local/bin/hotswap",
                "  ✓ running, and starts at login",
            ]
        );
        assert!(passed(&[section]));
    }

    #[test]
    fn a_daemon_that_is_down_or_another_version_fails_with_the_command_that_fixes_it() {
        let with = |daemon| HotswapFacts { daemon, ..healthy() };
        assert_eq!(
            hotswap_checks(&with(Daemon::NotRunning))[1..],
            [
                "  ✗ the daemon isn't running, so nothing switches",
                "      start it with hotswap list",
                "  ✓ starts at login",
            ]
        );
        assert_eq!(
            hotswap_checks(&with(Daemon::OtherVersion))[1..3],
            [
                "  ✗ the daemon is a different hotswap version",
                "      restart it with hotswap install",
            ]
        );
        assert!(!passed(&[hotswap_section(&with(Daemon::OtherVersion))]));
    }

    #[test]
    fn a_daemon_of_another_build_that_serves_this_one_only_warns_in_the_same_words() {
        let facts = HotswapFacts {
            daemon: Daemon::OtherBuild(String::from("0.0.9")),
            ..healthy()
        };
        assert_eq!(
            hotswap_checks(&facts)[1..3],
            [
                "  ! the daemon is a different hotswap version",
                "      restart it with hotswap install",
            ]
        );
        assert!(passed(&[hotswap_section(&facts)]));
    }

    #[test]
    fn a_missing_service_or_path_entry_only_warns_and_a_program_the_hooks_cant_name_fails() {
        let off_path = HotswapFacts {
            program: Ok(ProgramFacts {
                path: String::from("/opt/homebrew/bin/hotswap"),
                folder: String::from("/opt/homebrew/bin"),
                on_path: false,
            }),
            service: ServiceState::NotInstalled,
            ..healthy()
        };
        assert_eq!(
            hotswap_checks(&off_path),
            [
                "  ! /opt/homebrew/bin isn't on your PATH, so typing hotswap won't find it",
                "      add /opt/homebrew/bin to PATH in your shell's profile",
                "  ✓ running",
                "  ! hotswap won't start at login",
                "      set that up with hotswap install",
            ]
        );
        assert!(passed(&[hotswap_section(&off_path)]));
        let misnamed = HotswapFacts {
            program: Err(String::from(
                "/tmp/hs must be named hotswap for hotswap to know its own hooks; rename it, then run it again",
            )),
            ..healthy()
        };
        assert_eq!(
            hotswap_checks(&misnamed)[..1],
            ["  ✗ /tmp/hs must be named hotswap for hotswap to know its own hooks; rename it, then run it again"]
        );
        assert!(!passed(&[hotswap_section(&misnamed)]));
    }

    #[test]
    fn a_service_that_isnt_loaded_or_is_another_homes_warns() {
        let unloaded = HotswapFacts {
            service: ServiceState::Installed { loaded: false },
            ..healthy()
        };
        assert_eq!(
            hotswap_checks(&unloaded)[2..],
            [
                "  ! hotswap is set to start at login, but the service isn't loaded",
                "      reload it with hotswap install",
            ]
        );
        let other = HotswapFacts {
            service: ServiceState::OtherHome,
            ..healthy()
        };
        assert_eq!(
            hotswap_checks(&other)[2..],
            ["  ! the background service starts hotswap for another HOTSWAP_HOME, not this one"]
        );
    }

    #[test]
    fn a_system_without_systemd_fails_saying_hotswap_cant_keep_switching_there() {
        let facts = HotswapFacts {
            service: ServiceState::NoServiceManager,
            ..healthy()
        };
        assert_eq!(
            hotswap_checks(&facts)[2..],
            [
                "  ✗ this system has no systemd user service manager (no systemctl), so hotswap can't keep \
                 switching in the background; hotswap needs systemd and doesn't fit a system without it"
            ]
        );
        assert!(!passed(&[hotswap_section(&facts)]));
    }

    #[test]
    fn a_vault_key_in_the_folder_store_warns_unless_file_stores_put_it_there() {
        let facts = HotswapFacts {
            key_in_folder_store: true,
            ..healthy()
        };
        assert_eq!(
            hotswap_checks(&facts)[2..],
            [
                "  ! no system password store, so hotswap's encryption key is kept in a file in \
                 ~/.local/share/hotswap"
            ]
        );
        let chosen = HotswapFacts {
            debug: Ok(DebugSettings {
                file_stores: true,
                ..DebugSettings::default()
            }),
            ..facts
        };
        assert!(
            !hotswap_checks(&chosen)
                .iter()
                .any(|line| line.contains("password store"))
        );
    }

    #[test]
    fn detailed_logging_is_information_and_debug_overrides_warn_one_per_line() {
        let facts = HotswapFacts {
            debug: Ok(DebugSettings {
                log: true,
                settle_seconds: Some(2),
                file_stores: true,
                ..DebugSettings::default()
            }),
            ..healthy()
        };
        assert_eq!(
            hotswap_checks(&facts)[2..],
            [
                "    detailed logging is on; turn it off with hotswap debug off",
                "  ! debug overrides are set in settings.json:",
                "      debug.settle_seconds: 2",
                "      debug.file_stores: on",
            ]
        );
        assert!(passed(&[hotswap_section(&facts)]));
    }

    #[test]
    fn an_app_this_os_lacks_has_no_section_with_or_without_a_daemon() {
        let lacking = api::SetupProblem {
            code: SetupProblemCode::NotAvailable,
            message: String::from("not available on this OS"),
        };
        let mut facts = app_facts(
            App::ClaudeDesktop,
            report(App::ClaudeDesktop, ActiveAccount::None, vec![]),
        );
        if let Some(report) = &mut facts.accounts {
            report.entry.setup_problem = Some(lacking);
        }
        assert_eq!(app_section(&facts, now(), &TimeZone::UTC), None);
        let without_daemon = AppFacts {
            accounts: None,
            setup_here: Some(SetupProblem::NotAvailable),
            ..facts
        };
        assert_eq!(app_section(&without_daemon, now(), &TimeZone::UTC), None);
    }

    #[test]
    fn an_app_that_isnt_installed_is_one_unmarked_line() {
        let elsewhere = api::SetupProblem {
            code: SetupProblemCode::NotInstalled,
            message: String::from("not installed at /Applications/Claude.app"),
        };
        let mut desktop = app_facts(
            App::ClaudeDesktop,
            report(App::ClaudeDesktop, ActiveAccount::None, vec![]),
        );
        if let Some(report) = &mut desktop.accounts {
            report.entry.setup_problem = Some(elsewhere);
        }
        assert_eq!(lines(&section(&desktop)), ["Claude desktop app: not installed"]);
        assert!(passed(&[section(&desktop)]));

        for accounts in [Some(report(App::Codex, ActiveAccount::None, vec![])), None] {
            let codex = AppFacts {
                version: Version::NotFound,
                hooks: Fact::Known(hook_facts(
                    "~/.codex/hooks.json",
                    vec![("Stop", EventState::Missing)],
                    Some(false),
                )),
                accounts,
                ..app_facts(App::Codex, report(App::Codex, ActiveAccount::None, vec![]))
            };
            assert_eq!(
                lines(&section(&codex)),
                ["Codex: not installed (no codex command on your PATH)"]
            );
        }
    }

    #[test]
    fn the_heading_names_the_app_with_its_version_number() {
        assert_eq!(version_number("2.1.0 (Claude Code)"), "2.1.0");
        assert_eq!(version_number("codex-cli 0.50.0"), "0.50.0");
        assert_eq!(version_number("dev build"), "dev build");
        let facts = AppFacts {
            version: Version::Known(String::from("2.1.0 (Claude Code)")),
            ..app_facts(
                App::ClaudeCode,
                report(App::ClaudeCode, saved("work"), vec![login("work"), login("home")]),
            )
        };
        assert_eq!(
            lines(&section(&facts)),
            ["Claude Code 2.1.0", "", "  ✓ 2 saved accounts, using work"]
        );
        let unknown = AppFacts {
            version: Version::Unknown(String::from("claude --version: exit status 1")),
            ..facts
        };
        assert_eq!(
            lines(&section(&unknown))[..3],
            [
                "Claude Code",
                "",
                "  ! couldn't read Claude Code's version (claude --version: exit status 1)"
            ]
        );
    }

    #[test]
    fn a_setup_problem_fails_in_its_own_words() {
        let mut facts = app_facts(
            App::ClaudeCode,
            report(App::ClaudeCode, saved("work"), vec![login("work"), login("home")]),
        );
        if let Some(report) = &mut facts.accounts {
            report.entry.setup_problem = Some(api::SetupProblem {
                code: SetupProblemCode::Environment,
                message: SetupProblem::Environment(vec![String::from("ANTHROPIC_API_KEY")]).to_string(),
            });
        }
        assert_eq!(
            lines(&section(&facts))[2],
            "  ✗ ANTHROPIC_API_KEY is set, so Claude Code ignores your saved accounts; unset it to let hotswap \
             switch Claude Code"
        );
    }

    #[test]
    fn current_and_approved_hooks_pass_in_one_line() {
        let facts = AppFacts {
            hooks: Fact::Known(hook_facts(
                "~/.codex/hooks.json",
                vec![("Stop", EventState::Current)],
                Some(true),
            )),
            ..app_facts(
                App::Codex,
                report(App::Codex, saved("main"), vec![login("main"), login("spare")]),
            )
        };
        assert_eq!(
            lines(&section(&facts))[2..],
            ["  ✓ hooks installed", "  ✓ 2 saved accounts, using main"]
        );
    }

    #[test]
    fn missing_outdated_disabled_or_unapproved_hooks_fail_with_their_fix() {
        let claude = |events, all_disabled| AppFacts {
            hooks: Fact::Known(HookFacts {
                all_disabled,
                ..hook_facts("~/.claude/settings.json", events, None)
            }),
            ..app_facts(
                App::ClaudeCode,
                report(App::ClaudeCode, saved("work"), vec![login("work"), login("home")]),
            )
        };
        let missing = claude(
            vec![("StopFailure", EventState::Missing), ("Stop", EventState::Outdated)],
            false,
        );
        assert_eq!(
            lines(&section(&missing))[2..6],
            [
                "  ✗ one of hotswap's hooks is missing, so Claude Code won't switch on its own",
                "      add them with hotswap install",
                "  ✗ hotswap's hooks are out of date",
                "      update them with hotswap install",
            ]
        );
        let disabled = claude(
            vec![("StopFailure", EventState::Current), ("Stop", EventState::Current)],
            true,
        );
        assert_eq!(
            lines(&section(&disabled))[2..4],
            [
                "  ✗ disableAllHooks is on in ~/.claude/settings.json, so hotswap can't switch on its own",
                "      turn it off there",
            ]
        );
        let unapproved = AppFacts {
            hooks: Fact::Known(hook_facts(
                "~/.codex/hooks.json",
                vec![("Stop", EventState::Current)],
                Some(false),
            )),
            ..app_facts(
                App::Codex,
                report(App::Codex, saved("main"), vec![login("main"), login("spare")]),
            )
        };
        assert_eq!(
            lines(&section(&unapproved))[2..],
            [
                "  ✗ Codex hasn't approved hotswap's hook, so Codex won't switch on its own",
                "      approve it: start codex and accept the prompt, or type /hooks",
                "  ✓ 2 saved accounts, using main",
            ]
        );
        assert!(!passed(&[section(&unapproved)]));
    }

    #[test]
    fn an_unreadable_hook_file_fails_and_without_a_daemon_only_the_files_are_checked() {
        let facts = AppFacts {
            version: Version::Known(String::from("codex-cli 0.50.0")),
            hooks: Fact::Unknown(String::from("~/.codex/hooks.json isn't a JSON object")),
            accounts: None,
            ..app_facts(App::Codex, report(App::Codex, ActiveAccount::None, vec![]))
        };
        assert_eq!(
            lines(&section(&facts)),
            ["Codex 0.50.0", "", "  ✗ ~/.codex/hooks.json isn't a JSON object"]
        );
    }

    #[test]
    fn too_few_accounts_no_login_or_an_unknown_one_say_what_to_run() {
        let one = app_facts(App::Codex, report(App::Codex, saved("main"), vec![login("main")]));
        assert_eq!(
            lines(&section(&one))[2..],
            [
                "  ! only one saved account, so there's nothing to switch to",
                "      add another with hotswap codex login",
            ]
        );
        let none = app_facts(App::Codex, report(App::Codex, ActiveAccount::None, vec![]));
        assert_eq!(
            lines(&section(&none))[2..],
            [
                "  ! no saved accounts, so there's nothing to switch to",
                "      add one with hotswap codex login",
                "  ! not logged in",
                "      sign in with hotswap codex login",
            ]
        );
        let unknown = app_facts(
            App::ClaudeCode,
            report(App::ClaudeCode, ActiveAccount::Unsaved, vec![login("a"), login("b")]),
        );
        assert_eq!(
            lines(&section(&unknown))[2..],
            [
                "  ✓ 2 saved accounts",
                "  ✗ hotswap can't tell which account is signed in, so it won't switch away from it",
                "      check again in a minute with hotswap claude-code list",
            ]
        );
    }

    #[test]
    fn signed_out_expired_and_misfiled_logins_fail_and_expiring_ones_warn() {
        let at = |days: i64| hotswap_protocol::time::Time::from(now() + SignedDuration::from_hours(24 * days));
        let mark = |reason| SignedOut {
            at: at(-1),
            reason,
            message: String::new(),
        };
        let logins = vec![
            AccountEntry {
                signed_out: Some(mark(SignedOutReason::Rejected)),
                ..login("main")
            },
            AccountEntry {
                signed_out: Some(mark(SignedOutReason::Expired)),
                ..login("old")
            },
            AccountEntry {
                expires_at: Some(at(-1)),
                ..login("gone")
            },
            AccountEntry {
                expires_at: Some(at(2)),
                ..login("soon")
            },
            AccountEntry {
                expires_at: Some(at(2)),
                renewal_failed: Some(RenewalFailed {
                    at: at(-1),
                    reason: String::from("Anthropic answered 500"),
                }),
                ..login("stuck")
            },
            AccountEntry {
                expires_at: Some(at(30)),
                renewal_failed: Some(RenewalFailed {
                    at: at(-1),
                    reason: String::from("Anthropic answered 500"),
                }),
                ..login("later")
            },
            login("work"),
        ];
        let mut report = report(App::ClaudeCode, saved("work"), logins);
        report.misfiled = Ok(vec![AccountId {
            key: String::from("key-work"),
            name: String::from("work"),
        }]);
        let section = section(&app_facts(App::ClaudeCode, report));
        assert_eq!(
            lines(&section)[2..],
            [
                "  ✓ 7 saved accounts, using work",
                "  ✗ main is signed out",
                "      sign in again with hotswap claude-code login",
                "  ✗ old's login expired",
                "      sign in again with hotswap claude-code login",
                "  ✗ gone's login expired on Nov 6",
                "      sign in again with hotswap claude-code login",
                "  ! soon's login expires Nov 9",
                "      sign in again before then with hotswap claude-code login",
                "  ! stuck's login expires Nov 9, and hotswap couldn't renew it (Anthropic answered 500)",
                "      sign in again before then with hotswap claude-code login",
                "  ✗ work's saved login is for a different account",
                "      remove it with hotswap claude-code remove work, then sign in again with hotswap claude-code \
                 login",
            ]
        );
    }

    #[test]
    fn a_check_for_misfiled_logins_the_daemon_couldnt_make_warns_for_claude_code_only() {
        let unchecked = |app| AppReport {
            misfiled: Err(String::from("couldn't check the saved logins")),
            ..report(app, saved("work"), vec![login("work"), login("home")])
        };
        let code = section(&app_facts(App::ClaudeCode, unchecked(App::ClaudeCode)));
        assert_eq!(
            lines(&code)[2..],
            [
                "  ✓ 2 saved accounts, using work",
                "  ! couldn't check the saved logins, so a login saved under the wrong account would go unnoticed",
            ]
        );
        let codex = section(&app_facts(App::Codex, unchecked(App::Codex)));
        assert_eq!(lines(&codex)[2..], ["  ✓ 2 saved accounts, using work"]);
    }

    #[test]
    fn rollouts_the_daemon_couldnt_tell_the_thread_of_are_a_quiet_line_that_fails_nothing() {
        let threadless = |count| {
            let mut report = report(App::Codex, saved("work"), vec![login("work"), login("home")]);
            report.entry.threadless_rollouts = count;
            vec![section(&app_facts(App::Codex, report))]
        };
        assert_eq!(
            render(&threadless(0))[2..],
            ["  ✓ 2 saved accounts, using work", "", "No problems."]
        );
        assert_eq!(
            render(&threadless(1))[2..],
            [
                "  ✓ 2 saved accounts, using work",
                "    couldn't tell which thread 1 rollout belongs to, so auto-swap at a usage limit may miss it; the \
                 log names it",
                "",
                "No problems.",
            ]
        );
        assert_eq!(
            render(&threadless(3))[3],
            "    couldn't tell which threads 3 rollouts belong to, so auto-swap at a usage limit may miss them; the log \
             names them"
        );
    }

    /// Claude Code with `work` and `personal` saved, under keys that name an organization, and this config.
    fn claude_code_with_config(config: serde_json::Value, dialog_off: bool) -> AppFacts {
        let keyed = |name: &str| AccountEntry {
            key: format!("{name}/org"),
            ..login(name)
        };
        AppFacts {
            hooks: Fact::Known(HookFacts {
                dialog_off: Some(dialog_off),
                ..hook_facts(
                    "~/.claude/settings.json",
                    vec![("StopFailure", EventState::Current), ("Stop", EventState::Current)],
                    None,
                )
            }),
            claude_config: Fact::Known(ClaudeJson {
                file: String::from("~/.claude.json"),
                config: serde_json::from_value(config).unwrap(),
            }),
            ..app_facts(
                App::ClaudeCode,
                report(App::ClaudeCode, saved("work"), vec![keyed("work"), keyed("personal")]),
            )
        }
    }

    fn every_move_approved() -> serde_json::Value {
        serde_json::json!({
            "approvedAccountMoves": {
                "login:work:org>login:personal:org": true,
                "login:personal:org>login:work:org": true,
            },
            "knownAccounts": {
                "work": {"organizations": {"org": "Org"}},
                "personal": {"organizations": {"org": "Org"}},
            },
        })
    }

    #[test]
    fn approved_moves_and_the_dialog_turned_off_say_nothing() {
        let section = section(&claude_code_with_config(every_move_approved(), true));
        assert_eq!(
            lines(&section)[2..],
            ["  ✓ hooks installed", "  ✓ 2 saved accounts, using work"]
        );
    }

    #[test]
    fn an_unapproved_move_or_the_dialog_left_on_fail_once_with_one_fix() {
        let unapproved = serde_json::json!({
            "approvedAccountMoves": {"login:work:org>login:personal:org": true},
            "knownAccounts": {"work": {"organizations": {"org": "Org"}}},
        });
        for (config, dialog_off) in [
            (unapproved.clone(), false),
            (unapproved, true),
            (every_move_approved(), false),
        ] {
            let section = section(&claude_code_with_config(config, dialog_off));
            let lines = lines(&section);
            assert_eq!(
                lines[lines.len() - 2..],
                [
                    "  ✗ a switch can stop sessions with \"This session belongs to another account\"",
                    "      fix it with hotswap install",
                ]
            );
            assert_eq!(lines.iter().filter(|line| line.contains("This session")).count(), 1);
        }
        let section = section(&claude_code_with_config(
            serde_json::json!({
                "approvedAccountMoves": {
                    "login:work:org>login:personal:org": true,
                    "login:personal:org>login:work:org": true,
                },
                "knownAccounts": {"work": {"organizations": {"org": "Org"}}},
            }),
            true,
        ));
        assert_eq!(
            lines(&section)[4..],
            [
                "  ! Claude Code can't show 1 saved account's name",
                "      fix it with hotswap install",
            ]
        );
    }

    #[test]
    fn the_approvals_are_checked_only_with_two_saved_logins_and_an_unreadable_config_fails() {
        let mut facts = claude_code_with_config(serde_json::json!({}), true);
        if let Some(report) = &mut facts.accounts {
            report.entry.accounts.truncate(1);
        }
        assert!(passed(&[section(&facts)]));
        facts.claude_config = Fact::Unknown(String::from("~/.claude.json isn't a JSON object (line 1, column 2)"));
        assert!(lines(&section(&facts)).contains(&String::from(
            "  ✗ ~/.claude.json isn't a JSON object (line 1, column 2)"
        )));
    }

    #[test]
    fn the_report_ends_with_how_many_checks_failed() {
        let ok = hotswap_section(&healthy());
        assert_eq!(render(std::slice::from_ref(&ok)).last().unwrap(), "No problems.");
        let down = hotswap_section(&HotswapFacts {
            daemon: Daemon::NotRunning,
            ..healthy()
        });
        assert_eq!(render(&[ok, down.clone()]).last().unwrap(), "1 problem.");
        let missing = hotswap_section(&HotswapFacts {
            program: Err(String::from("couldn't find hotswap's own path")),
            daemon: Daemon::NotRunning,
            ..healthy()
        });
        let rendered = render(&[down, missing]);
        assert_eq!(rendered.last().unwrap(), "3 problems.");
        assert_eq!(rendered[rendered.len() - 2], "");
    }

    fn days_from_now(days: i64) -> hotswap_protocol::time::Time {
        (now() + SignedDuration::from_hours(24 * days)).into()
    }

    /// Claude Code with three accounts, `personal` expiring in two days and `side` in use.
    fn three_claude_code_accounts() -> AppFacts {
        let at = days_from_now;
        AppFacts {
            version: Version::Known(String::from("2.1.0 (Claude Code)")),
            hooks: Fact::Known(HookFacts {
                dialog_off: Some(true),
                ..hook_facts(
                    "~/.claude/settings.json",
                    vec![("StopFailure", EventState::Current), ("Stop", EventState::Current)],
                    None,
                )
            }),
            ..app_facts(
                App::ClaudeCode,
                report(
                    App::ClaudeCode,
                    saved("side"),
                    vec![
                        login("work"),
                        AccountEntry {
                            expires_at: Some(at(2)),
                            ..login("personal")
                        },
                        login("side"),
                    ],
                ),
            )
        }
    }

    /// Codex with `main` signed out, `spare` in use, and its hook not approved.
    fn codex_with_one_signed_out() -> AppFacts {
        let at = days_from_now;
        AppFacts {
            version: Version::Known(String::from("codex-cli 0.50.0")),
            hooks: Fact::Known(hook_facts(
                "~/.codex/hooks.json",
                vec![("Stop", EventState::Current)],
                Some(false),
            )),
            ..app_facts(
                App::Codex,
                report(
                    App::Codex,
                    saved("spare"),
                    vec![
                        AccountEntry {
                            signed_out: Some(SignedOut {
                                at: at(-1),
                                reason: SignedOutReason::Rejected,
                                message: String::from("signed out"),
                            }),
                            ..login("main")
                        },
                        login("spare"),
                    ],
                ),
            )
        }
    }

    /// A realistic state: three Claude Code accounts with one expiring, Codex with one signed out and its
    /// hook unapproved, debug logging on, and no desktop app on Linux.
    #[test]
    fn a_whole_report_reads_as_sections_with_fixes_under_problems_and_a_count() {
        let hotswap = hotswap_section(&HotswapFacts {
            debug: Ok(DebugSettings {
                log: true,
                ..DebugSettings::default()
            }),
            ..healthy()
        });
        let mut desktop = app_facts(
            App::ClaudeDesktop,
            report(App::ClaudeDesktop, ActiveAccount::None, vec![]),
        );
        if let Some(report) = &mut desktop.accounts {
            report.entry.setup_problem = Some(api::SetupProblem {
                code: SetupProblemCode::NotAvailable,
                message: String::from("not available on this OS"),
            });
        }
        let mut sections = vec![hotswap];
        for facts in [&three_claude_code_accounts(), &desktop, &codex_with_one_signed_out()] {
            sections.extend(app_section(facts, now(), &TimeZone::UTC));
        }
        assert_eq!(
            render(&sections),
            [
                "hotswap 0.1.0 · Linux x86_64",
                "",
                "  ✓ installed at ~/.local/bin/hotswap",
                "  ✓ running, and starts at login",
                "    detailed logging is on; turn it off with hotswap debug off",
                "",
                "Claude Code 2.1.0",
                "",
                "  ✓ hooks installed",
                "  ✓ 3 saved accounts, using side",
                "  ! personal's login expires Nov 9",
                "      sign in again before then with hotswap claude-code login",
                "",
                "Codex 0.50.0",
                "",
                "  ✗ Codex hasn't approved hotswap's hook, so Codex won't switch on its own",
                "      approve it: start codex and accept the prompt, or type /hooks",
                "  ✓ 2 saved accounts, using spare",
                "  ✗ main is signed out",
                "      sign in again with hotswap codex login",
                "",
                "2 problems.",
            ]
        );
        assert!(!passed(&sections));
    }
}
