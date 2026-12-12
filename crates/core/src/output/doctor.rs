//! `doctor`'s checks: from facts gathered by the command and the daemon to `✓`, `!`, and `✗` lines, and
//! which of them fail.

use hotswap_protocol::accounts::{AccountId, ActiveAccount, AppEntry, SetupProblem};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Map, Value};

use crate::login::EXPIRY_WARNING;
use crate::model::{self, AccountKey, App};
use crate::output::checklist::{self, Mark};
use crate::output::style::Style;
use crate::output::{absence, messages};
use crate::settings::DebugSettings;
use crate::setup::ServiceState;
use crate::setup::account_moves::{self, DIALOG_VARIABLE};
use crate::setup::hook_files::HookCheck;
use crate::time::{format_date, format_time, shift};

/// The command that writes the hooks.
const INSTALL: &str = "hotswap install";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Check {
    level: Mark,
    text: String,
}

fn pass(text: impl Into<String>) -> Check {
    Check {
        level: Mark::Pass,
        text: text.into(),
    }
}

fn warn(text: impl Into<String>) -> Check {
    Check {
        level: Mark::Warn,
        text: text.into(),
    }
}

fn fail(text: impl Into<String>) -> Check {
    Check {
        level: Mark::Fail,
        text: text.into(),
    }
}

/// One heading and its checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    title: String,
    checks: Vec<Check>,
}

/// The sections as lines: each heading, its checks indented under it, and a blank line between sections.
pub fn render(sections: &[Section]) -> Vec<String> {
    let mut lines = Vec::new();
    for (i, section) in sections.iter().enumerate() {
        if i > 0 {
            lines.push(String::new());
        }
        lines.push(section.title.clone());
        lines.extend(
            section
                .checks
                .iter()
                .map(|check| checklist::line(check.level, &check.text, Style::Plain)),
        );
    }
    lines
}

/// Whether no check failed; `doctor` exits 1 otherwise.
pub fn passed(sections: &[Section]) -> bool {
    sections
        .iter()
        .flat_map(|section| &section.checks)
        .all(|check| check.level != Mark::Fail)
}

/// What the command finds out about hotswap itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotswapFacts {
    /// The OS and CPU, as Rust names them: `macos`, `aarch64`.
    pub os: &'static str,
    pub arch: &'static str,
    pub install_path: String,
    pub installed: bool,
    pub on_path: bool,
    pub daemon: Daemon,
    pub service: ServiceState,
    /// The user whose services stop while they are logged out (Linux lingering off), when it is so.
    pub stops_at_logout: Option<String>,
    /// The vault key is a file in hotswap's folder store rather than in the OS's password store.
    pub key_in_folder_store: bool,
    pub last_log_line: Option<String>,
    /// The debug settings, or why `settings.json` didn't load.
    pub debug: Result<DebugSettings, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Daemon {
    /// It runs this build.
    Running,
    NotRunning,
    /// It speaks another API version, or lacks a request this build sends.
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
    /// The command is there but gave no version, for this reason.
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
/// and the saved logins whose unexpired token belongs to another account.
#[derive(Debug, Clone, PartialEq)]
pub struct AppReport {
    pub entry: AppEntry,
    pub misfiled: Vec<AccountId>,
}

/// The `hotswap` section.
pub fn hotswap_section(facts: &HotswapFacts) -> Section {
    let mut checks = vec![pass(format!("{} ({})", os_name(facts.os), facts.arch))];
    let path = &facts.install_path;
    checks.push(match (facts.installed, facts.on_path) {
        (true, true) => pass(format!("installed at {path}, on PATH")),
        (true, false) => warn(format!(
            "installed at {path}, but its folder isn't on PATH; add it to use hotswap by name"
        )),
        (false, _) => fail(format!(
            "nothing is installed at {path}, which the hooks run; install hotswap with tools/install.sh"
        )),
    });
    checks.push(match &facts.daemon {
        Daemon::Running => pass("the daemon is running"),
        Daemon::NotRunning => fail("the daemon isn't running, so the hooks do nothing; run hotswap list to start it"),
        Daemon::OtherVersion => fail("the daemon runs another version of hotswap; restart it with hotswap install"),
        Daemon::OtherBuild(version) => warn(format!(
            "the daemon runs another build of hotswap ({version}); restart it with hotswap install"
        )),
        Daemon::Unreachable(error) => fail(format!("couldn't reach the daemon: {error}")),
    });
    checks.push(match facts.service {
        ServiceState::Installed { loaded: true } => pass("the background service is installed"),
        ServiceState::Installed { loaded: false } => {
            warn("the background service is installed but not loaded; run hotswap install")
        }
        ServiceState::NotInstalled => {
            warn("the background service isn't installed, so the daemon won't start at login; run hotswap install")
        }
        ServiceState::OtherHome => {
            warn("the background service runs another hotswap home's daemon, so this home's won't start at login")
        }
        ServiceState::Unsupported => warn("the background service is not supported on this OS yet"),
    });
    if let Some(user) = &facts.stops_at_logout {
        checks.push(warn(format!(
            "the background service stops while you are logged out; to keep it switching, have root run {}",
            messages::enable_linger(user)
        )));
    }
    // With `file_stores` on, the key is there by choice, and the debug check below says so.
    let file_stores = facts.debug.as_ref().is_ok_and(|debug| debug.file_stores);
    if facts.key_in_folder_store && !file_stores {
        checks.push(warn(
            "no password store was available, so the vault key is in a file in hotswap's folder",
        ));
    }
    checks.push(match &facts.last_log_line {
        Some(line) => pass(format!("last log line: {line}")),
        None => pass("the log is empty"),
    });
    match &facts.debug {
        Err(error) => checks.push(fail(error.clone())),
        Ok(debug) => {
            if debug.log {
                checks.push(warn("detailed logging is on; turn it off with hotswap debug off"));
            }
            if debug.has_overrides() {
                let overrides = messages::debug_status(debug).split_off(1);
                checks.push(warn(format!("debug overrides are set: {}", overrides.join(", "))));
            }
            if !debug.log && !debug.has_overrides() {
                checks.push(pass("no debug settings are on"));
            }
        }
    }
    Section {
        title: String::from("hotswap"),
        checks,
    }
}

/// One app's section.
pub fn app_section(facts: &AppFacts, now: Timestamp, tz: &TimeZone) -> Section {
    let app = facts.app;
    let problem = facts
        .accounts
        .as_ref()
        .and_then(|report| report.entry.setup_problem.as_ref());
    // An app that isn't here is no fault, and its hooks and logins don't matter until it is.
    if let Some(absence) = absence(app, problem, facts.version != Version::NotFound) {
        return Section {
            title: app.to_string(),
            checks: vec![warn(absence.line(app))],
        };
    }
    let mut checks = Vec::new();
    // The daemon judges the setup; without a daemon, the warning below says what is unknown.
    if facts.accounts.is_some() {
        checks.push(setup_check(problem));
    }
    match &facts.version {
        Version::Known(version) => checks.push(pass(version.clone())),
        Version::Unknown(error) => checks.push(warn(error.clone())),
        // An app without its command is absent, which the section said above instead.
        Version::NotFound | Version::NoCommand => {}
    }
    match &facts.hooks {
        Fact::Known(hooks) => hook_checks(hooks, &mut checks),
        Fact::Unknown(error) => checks.push(fail(error.clone())),
        Fact::NotApplicable => {}
    }
    match &facts.accounts {
        Some(report) => {
            account_checks(app, report, now, tz, &mut checks);
            move_checks(&facts.claude_config, &report.entry, &mut checks);
        }
        None => checks.push(warn("the accounts are unknown while the daemon isn't running")),
    }
    Section {
        title: app.to_string(),
        checks,
    }
}

fn setup_check(problem: Option<&SetupProblem>) -> Check {
    match problem {
        None => pass("no setup problem"),
        Some(problem) => fail(problem.message.clone()),
    }
}

/// The checks of the app's hook file.
fn hook_checks(hooks: &HookFacts, checks: &mut Vec<Check>) {
    let file = &hooks.file;
    if hooks.all_disabled {
        checks.push(fail(format!("disableAllHooks is on in {file}, so no hook runs")));
    }
    let missing = hooks.check.missing();
    let outdated = hooks.check.outdated();
    if !missing.is_empty() {
        let noun = if missing.len() == 1 { "hook" } else { "hooks" };
        checks.push(fail(format!(
            "{file} lacks hotswap's {} {noun}; run {INSTALL}",
            missing.join(" and ")
        )));
    }
    if !outdated.is_empty() {
        let (article, noun) = if outdated.len() == 1 {
            ("an ", "hook")
        } else {
            ("", "hooks")
        };
        checks.push(fail(format!(
            "{file} has {article}outdated hotswap {} {noun}; run {INSTALL}",
            outdated.join(" and ")
        )));
    }
    if hooks.check.is_current() {
        checks.push(pass(format!("the hooks in {file} are current")));
    }
    match hooks.dialog_off {
        Some(true) => checks.push(pass(format!(
            "Claude Code's session-account dialog is off ({DIALOG_VARIABLE} in {file})"
        ))),
        Some(false) => checks.push(fail(format!(
            "{file} doesn't set {DIALOG_VARIABLE}, so a session can stop with \"This session belongs to another \
             account\" after a switch; run {INSTALL}"
        ))),
        None => {}
    }
    // An approval matters only for a hook that is there.
    match hooks.approved {
        Some(true) => checks.push(pass("Codex has approved the hook")),
        Some(false) if missing.is_empty() => checks.push(fail(format!(
            "Codex hasn't approved the hook yet; {}",
            messages::approve_codex_hook()
        ))),
        _ => {}
    }
}

fn account_checks(app: App, report: &AppReport, now: Timestamp, tz: &TimeZone, checks: &mut Vec<Check>) {
    let entry = &report.entry;
    checks.push(match &entry.active {
        ActiveAccount::Saved(account) => pass(format!("active account: {}", account.name)),
        ActiveAccount::None => warn("not logged in"),
        ActiveAccount::Unsaved | ActiveAccount::Other => fail(
            "the active login isn't saved, because hotswap couldn't confirm whose it is, so hotswap won't switch away from it",
        ),
    });
    if entry.chat_signed_out {
        checks.push(warn(
            "chat is signed out: the app's cookies hold no claude.ai session; sign in to chat in the app",
        ));
    }
    match entry.accounts.len() {
        0 | 1 => checks.push(warn(format!(
            "fewer than two saved logins, so there is nothing to switch to; add one with hotswap {app} login"
        ))),
        count => checks.push(pass(format!("{count} saved logins"))),
    }
    for account in &entry.accounts {
        let name = &account.name;
        if report.misfiled.iter().any(|misfiled| misfiled.key == account.key) {
            checks.push(fail(format!(
                "{name}'s saved login belongs to another account; run hotswap {app} remove {name}, then sign in \
                 to it again with hotswap {app} login"
            )));
        }
        if let Some(mark) = &account.signed_out {
            // A reason from a newer daemon shows in the daemon's own words.
            let why: &str = model::SignedOutReason::try_from(mark.reason)
                .map_or(&mark.message, |reason| messages::signed_out_reason(reason));
            checks.push(fail(messages::signed_out_line(app, name, why)));
        } else if let Some(at) = account.expires_at.map(Timestamp::from) {
            let date = format_date(at, tz);
            if at <= now {
                checks.push(fail(format!(
                    "{name}'s login expired on {date}; sign in to it again with hotswap {app} login"
                )));
            } else if at <= shift(now, EXPIRY_WARNING) {
                checks.push(warn(format!(
                    "{name}'s login expires on {date}; sign in to it again with hotswap {app} login before then"
                )));
            }
        }
        // A signed-out login fails above, which says more than a failed renewal.
        if let (None, Some(failed)) = (&account.signed_out, &account.renewal_failed) {
            let when = format_time(Timestamp::from(failed.at), now, tz);
            checks.push(warn(format!(
                "{name}'s login couldn't be renewed before it expires ({}, {when}); hotswap tries again a day \
                 later",
                failed.reason
            )));
        }
    }
}

/// Whether Claude Code's config approves every session move between the saved accounts, which matters once
/// there are two.
fn move_checks(config: &Fact<ClaudeJson>, entry: &AppEntry, checks: &mut Vec<Check>) {
    let config = match config {
        Fact::Known(config) => config,
        Fact::Unknown(error) => return checks.push(fail(error.clone())),
        Fact::NotApplicable => return,
    };
    if entry.accounts.len() < 2 {
        return;
    }
    let file = &config.file;
    let keys: Vec<AccountKey> = entry
        .accounts
        .iter()
        .map(|account| AccountKey::from(account.key.clone()))
        .collect();
    let gaps = account_moves::gaps(&config.config, &keys);
    checks.push(if gaps.unapproved > 0 {
        fail(format!(
            "{file} doesn't approve {} of the {} session moves between saved accounts, so a switch can stop \
             sessions with \"This session belongs to another account\"; run {INSTALL}",
            gaps.unapproved, gaps.moves
        ))
    } else {
        pass(format!(
            "{file} approves the session moves between all {} saved accounts",
            keys.len()
        ))
    });
    if gaps.unnamed > 0 {
        let accounts = if gaps.unnamed == 1 { "account" } else { "accounts" };
        checks.push(warn(format!(
            "{file}'s knownAccounts can't name {} saved {accounts}, so Claude Code's dialogs can't either; run \
             {INSTALL}",
            gaps.unnamed
        )));
    }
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
            os: "macos",
            arch: "aarch64",
            install_path: String::from("~/.local/bin/hotswap"),
            installed: true,
            on_path: true,
            daemon: Daemon::Running,
            service: ServiceState::Installed { loaded: true },
            stops_at_logout: None,
            key_in_folder_store: false,
            last_log_line: Some(String::from("2026-11-07 12:00:00 daemon: started (pid 1)")),
            debug: Ok(DebugSettings::default()),
        }
    }

    fn levels(section: &Section) -> Vec<Mark> {
        section.checks.iter().map(|check| check.level).collect()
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
        let app = match app {
            App::ClaudeCode => api::App::ClaudeCode,
            App::ClaudeDesktop => api::App::ClaudeDesktop,
            App::Codex => api::App::Codex,
        };
        AppReport {
            entry: AppEntry {
                active,
                ..entry(app, logins)
            },
            misfiled: vec![],
        }
    }

    fn app_facts(app: App, report: AppReport) -> AppFacts {
        AppFacts {
            app,
            version: Version::NoCommand,
            hooks: Fact::NotApplicable,
            accounts: Some(report),
            claude_config: Fact::NotApplicable,
        }
    }

    fn texts(section: &Section, level: Mark) -> Vec<&str> {
        section
            .checks
            .iter()
            .filter(|check| check.level == level)
            .map(|check| check.text.as_str())
            .collect()
    }

    #[test]
    fn a_healthy_setup_passes_every_hotswap_check() {
        let section = hotswap_section(&healthy());
        assert_eq!(section.title, "hotswap");
        assert!(levels(&section).iter().all(|&level| level == Mark::Pass));
        assert_eq!(section.checks[0].text, "macOS (aarch64)");
        assert!(passed(&[section]));
    }

    #[test]
    fn a_daemon_that_is_down_or_another_version_fails() {
        for daemon in [
            Daemon::NotRunning,
            Daemon::OtherVersion,
            Daemon::Unreachable("x".into()),
        ] {
            let section = hotswap_section(&HotswapFacts { daemon, ..healthy() });
            assert!(!passed(&[section]));
        }
    }

    #[test]
    fn a_daemon_of_another_build_that_serves_this_one_only_warns() {
        let section = hotswap_section(&HotswapFacts {
            daemon: Daemon::OtherBuild("0.0.9".into()),
            ..healthy()
        });
        assert_eq!(
            texts(&section, Mark::Warn),
            ["the daemon runs another build of hotswap (0.0.9); restart it with hotswap install"]
        );
        assert!(passed(&[section]));
    }

    #[test]
    fn a_missing_service_or_path_entry_only_warns_and_a_missing_binary_fails() {
        let warned = hotswap_section(&HotswapFacts {
            on_path: false,
            service: ServiceState::NotInstalled,
            ..healthy()
        });
        assert_eq!(texts(&warned, Mark::Warn).len(), 2);
        assert!(passed(&[warned]));
        let missing = hotswap_section(&HotswapFacts {
            installed: false,
            ..healthy()
        });
        assert!(!passed(&[missing]));
    }

    #[test]
    fn a_service_installed_for_another_home_only_warns_and_says_so() {
        let section = hotswap_section(&HotswapFacts {
            service: ServiceState::OtherHome,
            ..healthy()
        });
        assert_eq!(
            texts(&section, Mark::Warn),
            ["the background service runs another hotswap home's daemon, so this home's won't start at login"]
        );
        assert!(passed(&[section]));
    }

    #[test]
    fn a_service_that_stops_at_logout_warns_with_the_command_that_keeps_it_running() {
        let section = hotswap_section(&HotswapFacts {
            stops_at_logout: Some(String::from("syed")),
            ..healthy()
        });
        assert_eq!(
            texts(&section, Mark::Warn),
            [
                "the background service stops while you are logged out; to keep it switching, have root run \
                 loginctl enable-linger syed"
            ]
        );
        assert!(passed(&[section]));
    }

    #[test]
    fn a_vault_key_in_the_folder_store_warns_unless_file_stores_put_it_there() {
        let fallback = hotswap_section(&HotswapFacts {
            key_in_folder_store: true,
            ..healthy()
        });
        assert_eq!(
            texts(&fallback, Mark::Warn),
            ["no password store was available, so the vault key is in a file in hotswap's folder"]
        );
        let chosen = hotswap_section(&HotswapFacts {
            key_in_folder_store: true,
            debug: Ok(DebugSettings {
                file_stores: true,
                ..DebugSettings::default()
            }),
            ..healthy()
        });
        assert_eq!(
            texts(&chosen, Mark::Warn),
            ["debug overrides are set: debug.file_stores: on"]
        );
    }

    #[test]
    fn debug_logging_and_overrides_warn_and_name_the_overrides() {
        let section = hotswap_section(&HotswapFacts {
            debug: Ok(DebugSettings {
                log: true,
                file_stores: true,
                ..DebugSettings::default()
            }),
            ..healthy()
        });
        assert_eq!(
            texts(&section, Mark::Warn),
            [
                "detailed logging is on; turn it off with hotswap debug off",
                "debug overrides are set: debug.file_stores: on"
            ]
        );
    }

    #[test]
    fn a_setup_problem_fails_except_a_desktop_app_that_is_not_installed_which_shows_only_that() {
        let with = |app, code, message: &str| {
            let mut report = report(app, ActiveAccount::None, vec![]);
            report.entry.setup_problem = Some(SetupProblem {
                code,
                message: message.to_owned(),
            });
            app_facts(app, report)
        };
        let code = with(
            App::ClaudeCode,
            SetupProblemCode::Environment,
            "CLAUDE_CONFIG_DIR is set, so Claude Code bypasses the saved login",
        );
        let section = app_section(&code, now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Fail),
            ["CLAUDE_CONFIG_DIR is set, so Claude Code bypasses the saved login"]
        );
        let unreadable = with(App::Codex, SetupProblemCode::Unreadable, "config.toml is malformed");
        assert!(!passed(&[app_section(&unreadable, now(), &TimeZone::UTC)]));
        let desktop = with(
            App::ClaudeDesktop,
            SetupProblemCode::NotInstalled,
            "not installed at /Applications/Claude.app",
        );
        let section = app_section(&desktop, now(), &TimeZone::UTC);
        assert_eq!(
            lines(&section),
            [
                "claude-desktop",
                "  ! claude-desktop: not installed at /Applications/Claude.app"
            ]
        );
        assert!(passed(&[section]));
    }

    fn hook_facts(events: Vec<(&'static str, EventState)>, approved: Option<bool>) -> HookFacts {
        HookFacts {
            file: String::from("~/.codex/hooks.json"),
            check: HookCheck { events, stray: vec![] },
            all_disabled: false,
            approved,
            dialog_off: None,
        }
    }

    #[test]
    fn missing_or_outdated_hooks_fail_and_name_the_events() {
        let mut facts = app_facts(
            App::ClaudeCode,
            report(App::ClaudeCode, saved("work"), vec![login("work"), login("personal")]),
        );
        facts.hooks = Fact::Known(hook_facts(
            vec![("StopFailure", EventState::Missing), ("Stop", EventState::Outdated)],
            None,
        ));
        let section = app_section(&facts, now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Fail),
            [
                "~/.codex/hooks.json lacks hotswap's StopFailure hook; run hotswap install",
                "~/.codex/hooks.json has an outdated hotswap Stop hook; run hotswap install"
            ]
        );
    }

    #[test]
    fn an_unknown_version_warns_an_unreadable_hook_file_fails_and_facts_that_do_not_apply_say_nothing() {
        let mut facts = app_facts(App::Codex, report(App::Codex, ActiveAccount::None, vec![]));
        let quiet = app_section(&facts, now(), &TimeZone::UTC);
        facts.version = Version::Unknown("codex --version failed (exit status: 1)".into());
        facts.hooks = Fact::Unknown("~/.codex/hooks.json: not JSON".into());
        let section = app_section(&facts, now(), &TimeZone::UTC);
        assert_eq!(section.checks.len(), quiet.checks.len() + 2);
        assert!(texts(&section, Mark::Warn).contains(&"codex --version failed (exit status: 1)"));
        assert!(texts(&section, Mark::Fail).contains(&"~/.codex/hooks.json: not JSON"));
        facts.version = Version::Known("codex-cli 1.0".into());
        assert!(texts(&app_section(&facts, now(), &TimeZone::UTC), Mark::Pass).contains(&"codex-cli 1.0"));
    }

    fn lines(section: &Section) -> Vec<String> {
        render(std::slice::from_ref(section))
    }

    /// Codex as the daemon reports it with no login, and with its hook current but not approved.
    fn codex_unapproved(version: Version) -> AppFacts {
        AppFacts {
            version,
            hooks: Fact::Known(hook_facts(vec![("Stop", EventState::Current)], Some(false))),
            ..app_facts(App::Codex, report(App::Codex, ActiveAccount::None, vec![]))
        }
    }

    #[test]
    fn a_desktop_app_this_os_lacks_shows_only_that() {
        let mut report = report(App::ClaudeDesktop, ActiveAccount::None, vec![]);
        report.entry.setup_problem = Some(SetupProblem {
            code: SetupProblemCode::NotAvailable,
            message: String::from("not available on this OS"),
        });
        let section = app_section(&app_facts(App::ClaudeDesktop, report), now(), &TimeZone::UTC);
        assert_eq!(
            lines(&section),
            ["claude-desktop", "  ! claude-desktop: not available on this OS"]
        );
        assert!(passed(&[section]));
    }

    #[test]
    fn codex_without_its_command_shows_only_that_with_or_without_a_daemon() {
        let mut facts = codex_unapproved(Version::NotFound);
        let expected = [
            "codex",
            "  ! codex isn't installed: there's no codex command on your PATH; install it to use codex with hotswap",
        ];
        let section = app_section(&facts, now(), &TimeZone::UTC);
        assert_eq!(lines(&section), expected);
        assert!(passed(&[section]));
        facts.accounts = None;
        assert_eq!(lines(&app_section(&facts, now(), &TimeZone::UTC)), expected);
    }

    #[test]
    fn codex_with_its_command_and_an_unapproved_hook_shows_every_check() {
        let section = app_section(
            &codex_unapproved(Version::Known("codex-cli 0.50.0".into())),
            now(),
            &TimeZone::UTC,
        );
        assert_eq!(
            lines(&section),
            [
                "codex",
                "  ✓ no setup problem",
                "  ✓ codex-cli 0.50.0",
                "  ✓ the hooks in ~/.codex/hooks.json are current",
                "  ✗ Codex hasn't approved the hook yet; approve it: run codex in a terminal and trust it, or use \
                 /hooks there",
                "  ! not logged in",
                "  ! fewer than two saved logins, so there is nothing to switch to; add one with hotswap codex login",
            ]
        );
        assert!(!passed(&[section]));
    }

    #[test]
    fn claude_code_without_the_claude_command_shows_only_that_it_isnt_installed() {
        let facts = AppFacts {
            version: Version::NotFound,
            ..app_facts(
                App::ClaudeCode,
                report(App::ClaudeCode, saved("work"), vec![login("work"), login("personal")]),
            )
        };
        let section = app_section(&facts, now(), &TimeZone::UTC);
        assert_eq!(
            lines(&section),
            [
                "claude-code",
                "  ! claude-code isn't installed: there's no claude command on your PATH; install it to use \
                 claude-code with hotswap",
            ]
        );
        assert!(passed(&[section]));
    }

    #[test]
    fn disabled_hooks_and_an_unapproved_codex_hook_fail() {
        let mut facts = app_facts(App::Codex, report(App::Codex, ActiveAccount::None, vec![]));
        let mut hooks = hook_facts(vec![("Stop", EventState::Current)], Some(false));
        hooks.all_disabled = true;
        facts.hooks = Fact::Known(hooks);
        let section = app_section(&facts, now(), &TimeZone::UTC);
        let failed = texts(&section, Mark::Fail);
        assert!(failed[0].starts_with("disableAllHooks is on"), "{failed:?}");
        assert!(
            failed[1].starts_with("Codex hasn't approved the hook yet"),
            "{failed:?}"
        );
        facts.hooks = Fact::Known(hook_facts(vec![("Stop", EventState::Current)], Some(true)));
        assert!(passed(&[app_section(&facts, now(), &TimeZone::UTC)]));
    }

    #[test]
    fn signed_out_expired_and_misfiled_logins_fail_and_expiring_ones_warn() {
        let soon = now() + SignedDuration::from_hours(48);
        let expires = |name: &str, at: Timestamp| AccountEntry {
            expires_at: Some(at.into()),
            ..login(name)
        };
        let mut report = report(
            App::ClaudeCode,
            saved("work"),
            vec![
                expires("work", soon),
                AccountEntry {
                    signed_out: Some(SignedOut {
                        at: now().into(),
                        reason: SignedOutReason::Expired,
                        message: "login expired".into(),
                    }),
                    ..expires("old", now() - SignedDuration::from_hours(1))
                },
                expires("gone", now() - SignedDuration::from_hours(1)),
                login("mixed"),
                expires("later", now() + SignedDuration::from_hours(24 * 4)),
                expires("fine", now() + SignedDuration::from_hours(24 * 30)),
            ],
        );
        report.misfiled = vec![AccountId {
            key: "key-mixed".into(),
            name: "mixed".into(),
        }];
        let section = app_section(&app_facts(App::ClaudeCode, report), now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Fail),
            [
                "claude-code: old is signed out (login expired); sign in to it again with hotswap claude-code login",
                "gone's login expired on Nov 7; sign in to it again with hotswap claude-code login",
                "mixed's saved login belongs to another account; run hotswap claude-code remove mixed, then sign in \
                 to it again with hotswap claude-code login",
            ]
        );
        assert_eq!(
            texts(&section, Mark::Warn),
            ["work's login expires on Nov 9; sign in to it again with hotswap claude-code login before then"]
        );
    }

    #[test]
    fn a_failed_renewal_before_expiry_warns_unless_the_login_is_signed_out() {
        let failed = Some(RenewalFailed {
            at: (now() - SignedDuration::from_hours(2)).into(),
            reason: "server error 503".into(),
        });
        let report = report(
            App::ClaudeCode,
            saved("work"),
            vec![
                AccountEntry {
                    renewal_failed: failed.clone(),
                    ..login("spare")
                },
                AccountEntry {
                    renewal_failed: failed,
                    signed_out: Some(SignedOut {
                        at: now().into(),
                        reason: SignedOutReason::Expired,
                        message: "login expired".into(),
                    }),
                    ..login("old")
                },
            ],
        );
        let section = app_section(&app_facts(App::ClaudeCode, report), now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Warn),
            [
                "spare's login couldn't be renewed before it expires (server error 503, 10 AM); hotswap tries again \
                 a day later"
            ]
        );
    }

    #[test]
    fn a_signed_out_reason_this_build_does_not_know_shows_the_daemons_words() {
        let report = report(
            App::Codex,
            saved("work"),
            vec![AccountEntry {
                signed_out: Some(SignedOut {
                    at: now().into(),
                    reason: SignedOutReason::Other,
                    message: "suspended".into(),
                }),
                ..login("work")
            }],
        );
        let section = app_section(&app_facts(App::Codex, report), now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Fail),
            ["codex: work is signed out (suspended); sign in to it again with hotswap codex login"]
        );
    }

    #[test]
    fn fewer_than_two_logins_warn_and_an_unsaved_active_login_fails() {
        let report = report(App::Codex, ActiveAccount::Unsaved, vec![login("work")]);
        let section = app_section(&app_facts(App::Codex, report), now(), &TimeZone::UTC);
        assert_eq!(texts(&section, Mark::Fail).len(), 1);
        assert!(texts(&section, Mark::Warn)[0].starts_with("fewer than two saved logins"));
    }

    #[test]
    fn a_signed_out_desktop_chat_warns() {
        let mut report = report(
            App::ClaudeDesktop,
            saved("work"),
            vec![login("work"), login("personal")],
        );
        report.entry.chat_signed_out = true;
        let section = app_section(&app_facts(App::ClaudeDesktop, report), now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Warn),
            ["chat is signed out: the app's cookies hold no claude.ai session; sign in to chat in the app"]
        );
        assert!(passed(&[section]));
    }

    #[test]
    fn without_the_daemon_the_accounts_are_unknown() {
        let mut facts = app_facts(App::Codex, report(App::Codex, ActiveAccount::None, vec![]));
        facts.accounts = None;
        let section = app_section(&facts, now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Warn),
            ["the accounts are unknown while the daemon isn't running"]
        );
        assert_eq!(section.checks.len(), 1, "no setup line without the daemon's judgment");
    }

    #[test]
    fn a_session_account_dialog_left_on_fails_and_one_turned_off_passes() {
        let mut facts = app_facts(
            App::ClaudeCode,
            report(App::ClaudeCode, saved("work"), vec![login("work"), login("personal")]),
        );
        let mut hooks = hook_facts(vec![("Stop", EventState::Current)], None);
        hooks.file = String::from("~/.claude/settings.json");
        hooks.dialog_off = Some(false);
        facts.hooks = Fact::Known(hooks.clone());
        let section = app_section(&facts, now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Fail),
            [
                "~/.claude/settings.json doesn't set CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG, so a session can stop with \
                 \"This session belongs to another account\" after a switch; run hotswap install"
            ]
        );
        hooks.dialog_off = Some(true);
        facts.hooks = Fact::Known(hooks);
        let section = app_section(&facts, now(), &TimeZone::UTC);
        assert!(texts(&section, Mark::Pass).contains(
            &"Claude Code's session-account dialog is off (CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG in \
                  ~/.claude/settings.json)"
        ));
        assert!(passed(&[section]));
    }

    /// Claude Code with `work` and `personal` saved, under keys that name an organization, and this config.
    fn claude_code_with_config(config: serde_json::Value) -> AppFacts {
        let keyed = |name: &str| AccountEntry {
            key: format!("{name}/org"),
            ..login(name)
        };
        AppFacts {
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

    #[test]
    fn a_session_move_between_saved_accounts_left_unapproved_fails() {
        let section = app_section(
            &claude_code_with_config(serde_json::json!({
                "approvedAccountMoves": {"login:work:org>login:personal:org": true},
                "knownAccounts": {"work": {"organizations": {"org": "Org"}}},
            })),
            now(),
            &TimeZone::UTC,
        );
        assert_eq!(
            texts(&section, Mark::Fail),
            [
                "~/.claude.json doesn't approve 1 of the 2 session moves between saved accounts, so a switch can \
                 stop sessions with \"This session belongs to another account\"; run hotswap install"
            ]
        );
        assert_eq!(
            texts(&section, Mark::Warn),
            [
                "~/.claude.json's knownAccounts can't name 1 saved account, so Claude Code's dialogs can't either; \
                 run hotswap install"
            ]
        );
    }

    #[test]
    fn every_session_move_approved_passes() {
        let section = app_section(
            &claude_code_with_config(serde_json::json!({
                "approvedAccountMoves": {
                    "login:work:org>login:personal:org": true,
                    "login:personal:org>login:work:org": true,
                },
                "knownAccounts": {
                    "work": {"organizations": {"org": "Org"}},
                    "personal": {"organizations": {"org": "Org"}},
                },
            })),
            now(),
            &TimeZone::UTC,
        );
        assert!(
            texts(&section, Mark::Pass)
                .contains(&"~/.claude.json approves the session moves between all 2 saved accounts")
        );
        assert!(passed(&[section]));
    }

    #[test]
    fn the_approvals_are_checked_only_with_two_saved_logins_and_an_unreadable_config_fails() {
        let mut facts = claude_code_with_config(serde_json::json!({}));
        if let Some(report) = &mut facts.accounts {
            report.entry.accounts.truncate(1);
        }
        let section = app_section(&facts, now(), &TimeZone::UTC);
        assert!(passed(&[section]));
        facts.claude_config = Fact::Unknown(String::from("~/.claude.json isn't a JSON object (line 1, column 2)"));
        let section = app_section(&facts, now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Fail),
            ["~/.claude.json isn't a JSON object (line 1, column 2)"]
        );
    }

    #[test]
    fn sections_render_as_marked_lines_with_a_blank_line_between() {
        let sections = [
            Section {
                title: "a".into(),
                checks: vec![pass("one"), warn("two")],
            },
            Section {
                title: "b".into(),
                checks: vec![fail("three")],
            },
        ];
        assert_eq!(render(&sections), ["a", "  ✓ one", "  ! two", "", "b", "  ✗ three"]);
        assert!(!passed(&sections));
    }
}
