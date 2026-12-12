//! `doctor`: gathers what this process can see (files, `PATH`, the apps' versions, the services) and what
//! the daemon reports (each app's entry in `accounts.list`, and `accounts.verify`), and has
//! `core::output::doctor` judge them.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use hotswap_adapters::service::BackgroundService;
use hotswap_adapters::{Env, FileVault, SystemClock, read_app_json};
use hotswap_core::model::App;
use hotswap_core::output::Printout;
use hotswap_core::output::doctor::{
    self, AppFacts, AppReport, ClaudeJson, Daemon, Fact, HookFacts, HotswapFacts, Section,
};
use hotswap_core::settings::Settings;
use hotswap_core::setup::account_moves;
use hotswap_core::setup::hook_files::{self, Platform, Program};
use hotswap_engine::ports::Clock;
use hotswap_protocol::accounts::Misfiled;
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::{Environment, Request};

use crate::client::{Client, ClientError, Reply, needed};
use crate::local::{self, codex_hook_approved, hook_files, on_path, program, version};

/// The end of the log read for its last line.
const LOG_TAIL_BYTES: u64 = 4096;

/// The report, which fails when a check failed. `environment` is where this command runs the apps, which
/// the daemon judges their setup by.
pub fn run(env: &Env, client: &Client, service: &impl BackgroundService, environment: Environment) -> Printout {
    let loaded = local::settings(env);
    let paths = loaded.as_ref().map(|s| s.paths.clone()).unwrap_or_default();
    let (daemon, mut apps) = ask_daemon(client, environment);
    let install_path = env.install_path();
    let hotswap = HotswapFacts {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        install_path: env.tilde(&install_path),
        installed: install_path.exists(),
        on_path: install_path.parent().is_some_and(on_path),
        daemon,
        service: service.status(),
        stops_at_logout: service.stops_at_logout(),
        key_in_folder_store: FileVault::key_in_folder_store(&env.folders),
        last_log_line: last_log_line(&env.folders.log()),
        debug: loaded
            .map(|settings: Settings| settings.debug)
            .map_err(|error| error.to_string()),
    };
    let mut sections: Vec<Section> = vec![doctor::hotswap_section(&hotswap)];
    let (now, tz) = (SystemClock.now(), SystemClock.time_zone());
    for app in App::ALL {
        let facts = AppFacts {
            app,
            version: version(env, app, &paths),
            hooks: hook_facts(env, app),
            accounts: apps.remove(&app),
            claude_config: claude_config(env, app),
        };
        sections.push(doctor::app_section(&facts, now, &tz));
    }
    Printout {
        lines: doctor::render(&sections),
        failed: !doctor::passed(&sections),
    }
}

/// What the daemon reports on each app it and this build know.
type Reports = BTreeMap<App, AppReport>;

/// Whether the daemon answers and can serve this build, and its report when it does. `doctor` starts no
/// daemon: one that isn't running is a finding.
fn ask_daemon(client: &Client, environment: Environment) -> (Daemon, Reports) {
    match report(client, environment) {
        Ok(Some(report)) => report,
        Ok(None) => (Daemon::NotRunning, Reports::new()),
        Err(ClientError::OtherVersion | ClientError::Lacks(_)) => (Daemon::OtherVersion, Reports::new()),
        Err(error) => (Daemon::Unreachable(error.to_string()), Reports::new()),
    }
}

/// Each app's entry, judged where this command runs the apps, and the misfiled logins among its saved
/// ones; `None` when no daemon runs.
fn report(client: &Client, environment: Environment) -> Result<Option<(Daemon, Reports)>, ClientError> {
    let list = Request::AccountsList {
        apps: None,
        refresh: false,
        environment: Some(environment),
    };
    let Some(listed) = client.call_if_running(&list)? else {
        return Ok(None);
    };
    let daemon = daemon(&listed);
    let misfiled = match client.call_if_running(&Request::AccountsVerify)? {
        Some(Reply {
            outcome: Outcome::Verified { misfiled },
            ..
        }) => misfiled,
        _ => Vec::new(),
    };
    let Outcome::Accounts { accounts } = listed.outcome else {
        return Ok(Some((
            Daemon::Unreachable(String::from("it answered something unexpected")),
            Reports::new(),
        )));
    };
    let apps = accounts
        .apps
        .into_iter()
        .filter_map(|entry| {
            let app = App::try_from(entry.app).ok()?;
            let misfiled = misfiled
                .iter()
                .filter(|Misfiled { app, .. }| *app == entry.app)
                .map(|misfiled| misfiled.account.clone())
                .collect();
            Some((app, AppReport { entry, misfiled }))
        })
        .collect();
    Ok(Some((daemon, apps)))
}

/// Whether the daemon that answered is this build, or another one that still serves it. A daemon that
/// lacks a request this build sends can't serve it.
fn daemon(reply: &Reply) -> Daemon {
    let hello = &reply.hello;
    if !needed().all(|need| hello.capabilities.iter().any(|capability| capability == need)) {
        Daemon::OtherVersion
    } else if hello.daemon.version == env!("CARGO_PKG_VERSION") {
        Daemon::Running
    } else {
        Daemon::OtherBuild(hello.daemon.version.clone())
    }
}

fn hook_facts(env: &Env, app: App) -> Fact<HookFacts> {
    let Some(file) = hook_files(env).into_iter().find(|file| file.app == app) else {
        return Fact::NotApplicable;
    };
    let approved = (app == App::Codex).then(|| codex_hook_approved(env));
    read_hooks(env, app, &file.path, approved).into()
}

/// The app's hook file, as `hook_files::check` finds hotswap's hooks in it.
fn read_hooks(env: &Env, app: App, path: &Path, approved: Option<bool>) -> Result<HookFacts, String> {
    let shown = env.tilde(path);
    let program = program(env).map_err(|error| error.to_string())?;
    let root = read_app_json(path)
        .map_err(|error| error.to_string())?
        .unwrap_or_default();
    let check = hook_files::check(&root, app, Program::new(&program, Platform::CURRENT))
        .map_err(|error| format!("{shown}: {error}"))?;
    Ok(HookFacts {
        file: shown,
        check,
        all_disabled: hook_files::all_disabled(&root),
        approved,
        dialog_off: (app == App::ClaudeCode).then(|| account_moves::dialog_off(&root)),
    })
}

/// Claude Code's `~/.claude.json`, where the session moves between saved accounts are approved; a missing
/// file reads as empty.
fn claude_config(env: &Env, app: App) -> Fact<ClaudeJson> {
    if app != App::ClaudeCode {
        return Fact::NotApplicable;
    }
    let path = env.claude_json();
    let file = env.tilde(&path);
    match read_app_json(&path) {
        Ok(config) => Fact::Known(ClaudeJson {
            file,
            config: config.unwrap_or_default(),
        }),
        Err(error) => Fact::Unknown(error.to_string()),
    }
}

/// The log's last line, read from its end.
fn last_log_line(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(LOG_TAIL_BYTES))).ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    String::from_utf8_lossy(&tail)
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use hotswap_protocol::hello::{API_VERSION, DaemonHello, DaemonInfo, capabilities};

    use super::*;

    /// A reply from a daemon of this version with these capabilities.
    fn reply_from(capabilities: Vec<String>) -> Reply {
        Reply {
            hello: DaemonHello {
                api_version: API_VERSION,
                daemon: DaemonInfo {
                    version: env!("CARGO_PKG_VERSION").into(),
                    run_id: "r".into(),
                },
                capabilities,
            },
            outcome: Outcome::ShuttingDown,
            raw: serde_json::Value::Null,
        }
    }

    #[test]
    fn a_daemon_with_every_capability_this_build_has_is_running() {
        assert_eq!(daemon(&reply_from(capabilities())), Daemon::Running);
    }

    #[test]
    fn a_daemon_that_lacks_a_request_this_build_sends_is_another_version() {
        for missing in [
            "accounts.list",
            "accounts.reset",
            "daemon.shutdown",
            "accounts.reset.kind",
        ] {
            let fewer = capabilities()
                .into_iter()
                .filter(|capability| capability != missing)
                .collect();
            assert_eq!(daemon(&reply_from(fewer)), Daemon::OtherVersion, "{missing}");
        }
    }

    #[test]
    fn a_daemon_without_event_subscriptions_still_serves_this_build() {
        let fewer = capabilities()
            .into_iter()
            .filter(|capability| capability != "events.subscribe")
            .collect();
        assert_eq!(daemon(&reply_from(fewer)), Daemon::Running);
    }

    #[test]
    fn the_last_log_line_skips_trailing_blank_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hotswap.log");
        assert_eq!(last_log_line(&path), None);
        std::fs::write(&path, "one\ntwo\n\n").unwrap();
        assert_eq!(last_log_line(&path).as_deref(), Some("two"));
    }
}
