//! `doctor`'s checks: from facts gathered by the command and the daemon to `✓`, `!`, and `✗` lines, and
//! which of them fail.

use hotswap_protocol::accounts::{AccountId, ActiveAccount, AppEntry, SetupProblem};
use hotswap_protocol::remote::{Orchestrator, OrchestratorRestart, OrchestratorState, RemoteAccount, RemoteStatus};
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::login::EXPIRY_WARNING;
use crate::model::{self, App};
use crate::output::checklist::{self, Mark};
use crate::output::remote::ShellHook;
use crate::output::style::Style;
use crate::output::{absence, messages, no_command, remote};
use crate::settings::DebugSettings;
use crate::setup::ServiceState;
use crate::setup::hook_files::HookCheck;
use crate::time::{format_date, format_time, shift};

/// The commands that write the hooks: the apps', and the remote config's.
const INSTALL: &str = "hotswap install";
const REMOTE_SETUP: &str = "hotswap remote setup";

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
        // An app that runs without its command, as Claude Code does from its IDE extensions, isn't absent
        // without it, but signing in runs it.
        Version::NotFound => checks.extend(
            app.command()
                .map(|command| warn(format!("{}; hotswap {app} login needs it", no_command(command)))),
        ),
        Version::Unknown(error) => checks.push(warn(error.clone())),
        Version::NoCommand => {}
    }
    match &facts.hooks {
        Fact::Known(hooks) => hook_checks(Ok(hooks), INSTALL, &mut checks),
        Fact::Unknown(error) => hook_checks(Err(error), INSTALL, &mut checks),
        Fact::NotApplicable => {}
    }
    match &facts.accounts {
        Some(report) => account_checks(app, report, now, tz, &mut checks),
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

/// The checks of one hook file; `fix` is the command that writes its hooks.
fn hook_checks(hooks: Result<&HookFacts, &str>, fix: &str, checks: &mut Vec<Check>) {
    let hooks = match hooks {
        Ok(hooks) => hooks,
        Err(error) => return checks.push(fail(error)),
    };
    let file = &hooks.file;
    if hooks.all_disabled {
        checks.push(fail(format!("disableAllHooks is on in {file}, so no hook runs")));
    }
    let missing = hooks.check.missing();
    let outdated = hooks.check.outdated();
    if !missing.is_empty() {
        let noun = if missing.len() == 1 { "hook" } else { "hooks" };
        checks.push(fail(format!(
            "{file} lacks hotswap's {} {noun}; run {fix}",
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
            "{file} has {article}outdated hotswap {} {noun}; run {fix}",
            outdated.join(" and ")
        )));
    }
    if hooks.check.is_current() {
        checks.push(pass(format!("the hooks in {file} are current")));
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
    }
}

/// What `doctor` finds out about remote, once it is set up.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteFacts {
    /// The orchestrator's title, from the settings.
    pub title: String,
    /// The hooks in the remote config's `settings.json`.
    pub hooks: Result<HookFacts, String>,
    /// Whether `doctor`'s own shell loaded the shell hook, and which shell it is.
    pub shell_hook: ShellHook,
    /// The daemon's `remote.status`, or why it didn't give one; `None` when no daemon answered.
    pub status: Option<Result<RemoteStatus, String>>,
}

/// The remote section: the sign-in, the remote hooks, the orchestrator, and the shell hook.
pub fn remote_section(facts: &RemoteFacts, now: Timestamp, tz: &TimeZone) -> Section {
    let mut checks = Vec::new();
    let status = facts.status.as_ref().and_then(|status| status.as_ref().ok());
    if let Some(status) = status {
        checks.extend(sign_in_checks(status.account.as_ref()));
    }
    hook_checks(facts.hooks.as_ref().map_err(String::as_str), REMOTE_SETUP, &mut checks);
    if let Some(status) = status {
        orchestrator_checks(&facts.title, &status.orchestrator, now, tz, &mut checks);
    }
    match &facts.status {
        None => checks.push(warn(
            "the remote account and the orchestrator are unknown while the daemon isn't running",
        )),
        Some(Err(error)) => checks.push(warn(format!(
            "the remote account and the orchestrator are unknown: {error}"
        ))),
        Some(Ok(_)) => {}
    }
    checks.push(match facts.shell_hook {
        ShellHook {
            loaded: true,
            shell: Some(shell),
        } => pass(format!("the shell hook is loaded in this {} shell", shell.as_str())),
        ShellHook { loaded: true, .. } => pass("the shell hook is loaded"),
        ShellHook { loaded: false, shell } => warn(remote::hook_hint(shell)),
    });
    Section {
        title: String::from("remote"),
        checks,
    }
}

fn sign_in_checks(account: Option<&RemoteAccount>) -> Vec<Check> {
    let Some(account) = account else {
        return vec![fail(
            "the remote config isn't signed in; run hotswap remote setup <name> to sign it in",
        )];
    };
    let mut checks = vec![pass(format!(
        "the remote config is signed in to {}",
        remote::account_label(account)
    ))];
    checks.extend(remote::not_reserve(account).map(warn));
    checks
}

/// Whether the orchestrator is connected, and the daemon's last restart of it.
fn orchestrator_checks(
    title: &str,
    orchestrator: &Orchestrator,
    now: Timestamp,
    tz: &TimeZone,
    checks: &mut Vec<Check>,
) {
    checks.push(match (orchestrator.state, &orchestrator.link) {
        (OrchestratorState::Stopped, _) => pass(format!(
            "the orchestrator \"{title}\" is stopped; hotswap remote <session> starts it"
        )),
        (OrchestratorState::Connected, Some(link)) => {
            pass(format!("the orchestrator \"{title}\" is connected: {link}"))
        }
        (OrchestratorState::Connected, None) => pass(format!("the orchestrator \"{title}\" is connected")),
        (OrchestratorState::Connecting, _) => warn(format!(
            "the orchestrator \"{title}\" isn't connected yet; hotswap.log says why when it restarts it"
        )),
        (OrchestratorState::Other, _) => warn(format!(
            "the orchestrator \"{title}\" is in a state this hotswap doesn't know"
        )),
    });
    if let Some(restart) = &orchestrator.last_restart {
        let why = match restart.reason {
            OrchestratorRestart::Gone => ", because its process was gone",
            OrchestratorRestart::Offline => ", because Remote Control was not connected",
            OrchestratorRestart::Slept => ", because the machine slept",
            OrchestratorRestart::LimitReset => ", because its usage limit reset",
            OrchestratorRestart::Other => "",
        };
        checks.push(pass(format!(
            "last restart by hotswap: {}{why}",
            format_time(restart.at.into(), now, tz)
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
    use hotswap_protocol::accounts::{self as api, AccountEntry, SetupProblemCode, SignedOut, SignedOutReason, Usage};
    use hotswap_protocol::remote::LastRestart;
    use jiff::SignedDuration;

    use super::*;
    use crate::remote::attach::Shell;
    use crate::setup::hook_files::EventState;
    use crate::testing::api::{entry, remote_account};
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
            reserve: false,
            expires_at: None,
            signed_out: None,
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
    fn claude_code_without_the_claude_command_still_shows_its_accounts() {
        let facts = AppFacts {
            version: Version::NotFound,
            ..app_facts(
                App::ClaudeCode,
                report(App::ClaudeCode, saved("work"), vec![login("work"), login("personal")]),
            )
        };
        assert_eq!(
            lines(&app_section(&facts, now(), &TimeZone::UTC)),
            [
                "claude-code",
                "  ✓ no setup problem",
                "  ! there's no claude command on your PATH; hotswap claude-code login needs it",
                "  ✓ active account: work",
                "  ✓ 2 saved logins",
            ]
        );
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

    fn remote_status(state: OrchestratorState) -> RemoteStatus {
        RemoteStatus {
            settings: None,
            config: "/data/claude-remote".into(),
            account: Some(remote_account(true)),
            state: hotswap_protocol::remote::RemoteState::Running,
            orchestrator: Orchestrator {
                state,
                link: (state == OrchestratorState::Connected).then(|| "https://claude.ai/code/session_01".into()),
                job_id: Some("0f3c9a21".into()),
                last_restart: None,
            },
            remote: vec![],
            local: vec![],
        }
    }

    /// Remote signed in with current hooks, its orchestrator connected, in a zsh with the hook.
    fn remote_facts() -> RemoteFacts {
        let mut hooks = hook_facts(
            vec![("StopFailure", EventState::Current), ("Stop", EventState::Current)],
            None,
        );
        hooks.file = "/data/claude-remote/settings.json".into();
        RemoteFacts {
            title: "Remote orchestrator".into(),
            hooks: Ok(hooks),
            shell_hook: ShellHook {
                loaded: true,
                shell: Some(Shell::Zsh),
            },
            status: Some(Ok(remote_status(OrchestratorState::Connected))),
        }
    }

    fn remote_lines(facts: &RemoteFacts) -> Vec<String> {
        render(&[remote_section(facts, now(), &TimeZone::UTC)])
    }

    #[test]
    fn a_signed_in_remote_with_current_hooks_a_connected_orchestrator_and_the_shell_hook_passes() {
        let section = remote_section(&remote_facts(), now(), &TimeZone::UTC);
        assert_eq!(
            render(std::slice::from_ref(&section)),
            [
                "remote",
                "  ✓ the remote config is signed in to phone@home.example (phone · reserve)",
                "  ✓ the hooks in /data/claude-remote/settings.json are current",
                "  ✓ the orchestrator \"Remote orchestrator\" is connected: https://claude.ai/code/session_01",
                "  ✓ the shell hook is loaded in this zsh shell",
            ]
        );
        assert!(passed(&[section]));
    }

    #[test]
    fn a_remote_config_signed_out_fails_and_an_account_that_isnt_a_reserve_warns() {
        let mut facts = remote_facts();
        let mut status = remote_status(OrchestratorState::Stopped);
        status.account = None;
        facts.status = Some(Ok(status));
        let section = remote_section(&facts, now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Fail),
            ["the remote config isn't signed in; run hotswap remote setup <name> to sign it in"]
        );
        let mut facts = remote_facts();
        let mut status = remote_status(OrchestratorState::Connected);
        status.account = Some(remote_account(false));
        facts.status = Some(Ok(status));
        assert_eq!(
            texts(&remote_section(&facts, now(), &TimeZone::UTC), Mark::Warn),
            [
                "hotswap switches Claude Code to phone like any account; make it a reserve account with hotswap \
                 claude-code reserve phone"
            ]
        );
    }

    #[test]
    fn missing_or_outdated_remote_hooks_fail_with_remote_setup_as_the_fix() {
        let mut facts = remote_facts();
        let mut hooks = hook_facts(
            vec![("StopFailure", EventState::Missing), ("Stop", EventState::Outdated)],
            None,
        );
        hooks.file = "/data/claude-remote/settings.json".into();
        facts.hooks = Ok(hooks);
        let section = remote_section(&facts, now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Fail),
            [
                "/data/claude-remote/settings.json lacks hotswap's StopFailure hook; run hotswap remote setup",
                "/data/claude-remote/settings.json has an outdated hotswap Stop hook; run hotswap remote setup",
            ]
        );
        assert!(!passed(&[section]));
    }

    #[test]
    fn a_loaded_hook_in_a_shell_this_build_does_not_know_still_passes() {
        let facts = RemoteFacts {
            shell_hook: ShellHook {
                loaded: true,
                shell: None,
            },
            ..remote_facts()
        };
        assert!(remote_lines(&facts).contains(&"  ✓ the shell hook is loaded".to_owned()));
    }

    #[test]
    fn a_stopped_orchestrator_passes_and_one_still_connecting_warns_with_its_last_restart() {
        let stopped = RemoteFacts {
            status: Some(Ok(remote_status(OrchestratorState::Stopped))),
            ..remote_facts()
        };
        assert!(remote_lines(&stopped).contains(
            &"  ✓ the orchestrator \"Remote orchestrator\" is stopped; hotswap remote <session> starts it".to_owned()
        ));
        let mut status = remote_status(OrchestratorState::Connecting);
        status.orchestrator.last_restart = Some(LastRestart {
            at: "2026-11-07T11:40:00Z".parse::<Timestamp>().unwrap().into(),
            reason: OrchestratorRestart::Gone,
        });
        let connecting = RemoteFacts {
            status: Some(Ok(status)),
            ..remote_facts()
        };
        let section = remote_section(&connecting, now(), &TimeZone::UTC);
        assert_eq!(
            texts(&section, Mark::Warn),
            ["the orchestrator \"Remote orchestrator\" isn't connected yet; hotswap.log says why when it restarts it"]
        );
        assert!(
            texts(&section, Mark::Pass).contains(&"last restart by hotswap: 11:40 AM, because its process was gone")
        );
    }

    #[test]
    fn a_shell_without_the_hook_warns_with_the_line_to_add() {
        let facts = RemoteFacts {
            shell_hook: ShellHook {
                loaded: false,
                shell: Some(Shell::Zsh),
            },
            ..remote_facts()
        };
        assert_eq!(
            texts(&remote_section(&facts, now(), &TimeZone::UTC), Mark::Warn),
            [
                "the shell hook isn't loaded, so a moved session doesn't come back in its terminal by itself; add \
                 eval \"$(hotswap init zsh)\" to ~/.zshrc"
            ]
        );
    }

    #[test]
    fn without_the_daemon_the_remote_account_and_the_orchestrator_are_unknown() {
        let facts = RemoteFacts {
            status: None,
            ..remote_facts()
        };
        assert_eq!(
            remote_lines(&facts),
            [
                "remote",
                "  ✓ the hooks in /data/claude-remote/settings.json are current",
                "  ! the remote account and the orchestrator are unknown while the daemon isn't running",
                "  ✓ the shell hook is loaded in this zsh shell",
            ]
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
