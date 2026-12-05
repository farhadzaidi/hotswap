//! The stand-ins in a sandbox's `bin` folder, which are links to the sandbox binary:
//!
//! - `claude` signs in with `claude auth login`, stands in for a headless session with `-p`, plays what
//!   remote needs (see [`super::remote`]);
//! - `codex` signs in with `codex login`, plays Codex's background daemon, which only needs to run, and
//!   records every other command it is asked to run;
//! - `hotswap` runs the real hotswap, but never `uninstall` or an `install` that sets up the background
//!   service: launchd and systemd know one hotswap service per user, so either would reach the real one.

use std::fs;
use std::io::Write as _;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use hotswap_core::model::Service;
use hotswap_core::paths::{CODEX_HOME_VAR, HOTSWAP_HOME_VAR};
use hotswap_core::remote::command::CONFIG_VARIABLE;

use super::commands::find_account;
use super::remote;
use super::root::{HOME_VAR, ROOT_VAR, Root};
use super::{SandboxError, io_error};
use crate::logins::AppHomes;

/// The exit code for a command a stand-in doesn't play.
const UNSUPPORTED: u8 = 64;

/// The stand-ins' names in the sandbox's `bin` folder.
pub(super) const CLAUDE_STAND_IN: &str = "claude";
pub(super) const CODEX_STAND_IN: &str = "codex";
pub(super) const HOTSWAP_STAND_IN: &str = "hotswap";
/// The flag that runs `claude` headless.
pub(super) const HEADLESS_FLAG: &str = "-p";
/// Codex's background daemon runs as `codex app-server --listen <socket> --managed-daemon`.
pub(super) const APP_SERVER: &str = "app-server";
pub(super) const LISTEN_FLAG: &str = "--listen";
pub(super) const MANAGED_DAEMON_FLAG: &str = "--managed-daemon";
/// The only `install` the sandbox runs: one that sets up no background service.
pub(super) const INSTALL: &str = "install";
pub(super) const NO_SERVICE_FLAG: &str = "--no-service";

/// Runs the stand-in that `program` names, or `None` when it names none.
pub fn run_as(program: &Path, args: &[String]) -> Option<ExitCode> {
    let name = program.file_name()?.to_str()?;
    let play: fn(&Root, &[&str]) -> Result<ExitCode, SandboxError> = match name {
        CLAUDE_STAND_IN => claude,
        CODEX_STAND_IN => codex,
        HOTSWAP_STAND_IN => hotswap,
        _ => return None,
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = std::env::var_os(ROOT_VAR)
        .ok_or_else(|| SandboxError::Usage(format!("this {name} only runs inside a sandbox")))
        .and_then(|root| Root::existing(Path::new(&root)))
        .and_then(|root| play(&root, &args));
    Some(result.unwrap_or_else(|error| {
        eprintln!("{name} (sandbox stand-in): {error}");
        ExitCode::FAILURE
    }))
}

fn claude(root: &Root, args: &[&str]) -> Result<ExitCode, SandboxError> {
    match args {
        ["--version"] => println!("2.1.0 (Claude Code)"),
        // Another config folder keeps a login of its own, as the remote config does.
        ["auth", "login", ..] if std::env::var_os(CONFIG_VARIABLE).is_some() => {
            let (name, email) = signing_in_as(root, Service::Anthropic)?;
            remote::signs_in(root, &name, &email)?;
            println!("Signed in as {email}");
        }
        ["auth", "login", ..] => {
            let (name, email) = signing_in_as(root, Service::Anthropic)?;
            root.app_homes()
                .claude_code_signs_in(&name, &email)
                .map_err(io_error("write the login"))?;
            println!("Signed in as {email}");
        }
        ["auth", "logout"] => return remote::signs_out(root),
        ["--bg", rest @ ..] => return remote::start_background(root, rest),
        [remote::BACKGROUND_COMMAND, id, job, name, connected] => {
            return remote::background(root, id, job, name, *connected == remote::CONNECTED);
        }
        [remote::DAEMON_COMMAND] => return Ok(remote::daemon(root)),
        ["stop", job] => return remote::stop(root, job),
        ["rm", job] => return remote::remove(root, job),
        ["agents", "--json"] => return remote::agents(root),
        ["attach", job] => return Ok(remote::attach(root, job)),
        ["session", name] => return remote::session(root, name),
        // A headless session's process, which lives until it is stopped.
        [HEADLESS_FLAG, ..] => super::until_stopped(),
        _ => {
            eprintln!("the sandbox's claude plays only sign-in, headless runs, and what remote needs");
            return Ok(ExitCode::from(UNSUPPORTED));
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn codex(root: &Root, args: &[&str]) -> Result<ExitCode, SandboxError> {
    if let [APP_SERVER, LISTEN_FLAG, _, MANAGED_DAEMON_FLAG] = args {
        super::until_stopped();
    }
    let mut calls = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.codex_calls())
        .map_err(io_error("record the call"))?;
    writeln!(calls, "{}", args.join(" ")).map_err(io_error("record the call"))?;
    // `hotswap codex login` points CODEX_HOME at a folder of its own.
    let codex_home = std::env::var_os(CODEX_HOME_VAR).map_or_else(|| root.codex_home(), PathBuf::from);
    let homes = AppHomes {
        codex_home,
        ..root.app_homes()
    };
    match args {
        ["--version"] => println!("codex-cli 0.50.0"),
        ["login"] => {
            let (name, email) = signing_in_as(root, Service::OpenAi)?;
            homes
                .codex_signs_in(&name, &email)
                .map_err(io_error("write the login"))?;
            println!("Successfully logged in");
        }
        ["logout"] => homes.codex_signs_out().map_err(io_error("remove the login"))?,
        [APP_SERVER, "daemon", "restart"] | ["queue", ..] => {}
        _ => {
            eprintln!("the sandbox's codex plays only login, logout, app-server daemon restart, queue, and --version");
            return Ok(ExitCode::from(UNSUPPORTED));
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The account `sandbox login-as` chose, which must be at `service`.
fn signing_in_as(root: &Root, service: Service) -> Result<(String, String), SandboxError> {
    let name = fs::read_to_string(root.login_as())
        .map_err(|_| SandboxError::Usage("choose whom to sign in to first, with sandbox login-as <name>".into()))?;
    let account = find_account(root, name.trim())?;
    if account.service != service {
        return Err(SandboxError::Usage(format!(
            "{} is a {} account, not a {service} one",
            account.handle, account.service
        )));
    }
    Ok((account.handle, account.email))
}

fn hotswap(root: &Root, args: &[&str]) -> Result<ExitCode, SandboxError> {
    match args {
        ["uninstall", ..] => {
            return Err(SandboxError::Usage(
                "the sandbox never runs uninstall: it would stop the real background service".into(),
            ));
        }
        [INSTALL, options @ ..] if !options.contains(&NO_SERVICE_FLAG) => {
            return Err(SandboxError::Usage(
                "the sandbox runs install only with --no-service: the background service would replace the real one"
                    .into(),
            ));
        }
        _ => {}
    }
    for name in [HOME_VAR, HOTSWAP_HOME_VAR, CODEX_HOME_VAR] {
        let folder = std::env::var_os(name).map(PathBuf::from);
        // Without HOTSWAP_HOME or CODEX_HOME, hotswap uses folders inside HOME.
        if folder
            .as_ref()
            .map_or(name == HOME_VAR, |folder| !folder.starts_with(root.path()))
        {
            return Err(SandboxError::Usage(format!(
                "{name} must be inside the sandbox at {}",
                root.path().display()
            )));
        }
    }
    let error = std::process::Command::new(root.installed_hotswap()).args(args).exec();
    Err(io_error("run hotswap")(error))
}
