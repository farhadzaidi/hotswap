//! What a command reads from the machine it runs on, outside the daemon: `settings.json` for what is set
//! up before the engine runs, the variables set where the command runs, `PATH`, and where the hooks go.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hotswap_adapters::{Env, FileStore, as_on_disk, codex_config, ran_as};
use hotswap_core::model::App;
use hotswap_core::output::absence_here;
use hotswap_core::output::doctor::Version;
use hotswap_core::paths::PATH_VAR;
use hotswap_core::session;
use hotswap_core::settings::{Paths, Settings};
use hotswap_core::setup::program::{self, ProgramError};
use hotswap_core::setup::{self, hook_files};
use hotswap_engine::state::{self, LoadError};
use hotswap_protocol::request::Environment;
use thiserror::Error;

/// Why the path the hooks and the service run hotswap by can't be had.
#[derive(Debug, Error)]
pub enum ProgramPathError {
    #[error("couldn't find hotswap's own path: {0}")]
    Unknown(#[source] std::io::Error),
    #[error(transparent)]
    Program(#[from] ProgramError),
}

/// The settings, or the defaults when there is no file yet.
///
/// # Errors
///
/// Returns an error when the file can't be read or breaks a rule.
pub fn settings(env: &Env) -> Result<Settings, LoadError> {
    state::load_settings(&FileStore::new(&env.folders))
}

/// The names of the variables that are set, and not empty, in this process and that make Claude Code
/// bypass the saved login. Claude Code's setup depends on the shell it runs in, which the daemon can't
/// see, so the command tells the daemon their names. Only names leave the process: some of the values are
/// secrets.
pub fn environment() -> Environment {
    let is_set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    Environment {
        set_variables: session::hook::overrides(App::ClaudeCode, is_set)
            .into_iter()
            .map(str::to_owned)
            .collect(),
    }
}

/// Whether the folder is on this process's `PATH`.
pub fn on_path(folder: &Path) -> bool {
    std::env::var_os(PATH_VAR).is_some_and(|path| std::env::split_paths(&path).any(|entry| entry == folder))
}

/// An app's hook file.
pub struct HookFile {
    pub app: App,
    pub path: PathBuf,
}

/// Claude Code's `settings.json` and Codex's `hooks.json`.
pub fn hook_files(env: &Env) -> [HookFile; 2] {
    [
        HookFile {
            app: App::ClaudeCode,
            path: env.claude_settings(),
        },
        HookFile {
            app: App::Codex,
            path: env.codex_hooks(),
        },
    ]
}

/// The path the hooks and the background service run hotswap by: the one this command was run by, as
/// `core` chooses it.
///
/// # Errors
///
/// Returns an error when this program's own path can't be found, or can't be named in a hook.
pub fn program(env: &Env) -> Result<String, ProgramPathError> {
    let running = as_on_disk(std::env::current_exe().map_err(ProgramPathError::Unknown)?);
    // Without a working folder, a relative path the person ran can't be found, and the running path stands.
    let cwd = std::env::current_dir().unwrap_or_default();
    let ran = std::env::args_os()
        .next()
        .and_then(|arg0| ran_as(&arg0, &cwd, &running, &env.program_search()));
    Ok(program::hook_program(ran.as_deref(), &running, &cwd)?)
}

/// Whether Codex has approved hotswap's hook. A `config.toml` that can't be read approves nothing.
pub fn codex_hook_approved(env: &Env) -> bool {
    let file = env.codex_hooks();
    let Some(file) = file.to_str() else {
        return false;
    };
    codex_config(&env.codex_home)
        .is_ok_and(|config| hook_files::codex_approved(config.hook_states.iter().map(String::as_str), file))
}

/// Where the app's command is, on this process's `PATH` and where the settings say: whether the app is
/// installed where this command runs it. Everything that shows whether an app is installed asks this.
fn find_command(env: &Env, app: App, paths: &Paths) -> Option<PathBuf> {
    hotswap_adapters::find_command(app, paths, &env.program_search())
}

/// The apps with a command that isn't found. Which of them that makes absent is `core`'s to say.
pub fn commands_not_found(env: &Env, paths: &Paths) -> Vec<App> {
    App::ALL
        .into_iter()
        .filter(|&app| app.command().is_some() && find_command(env, app, paths).is_none())
        .collect()
}

/// The app's absence line where this command runs, or `None` when it is here, judged without the daemon
/// and without running anything: whether its command is found, and for the desktop app, whether it is
/// where the settings say, as the daemon judges its setup.
pub fn absence(env: &Env, app: App) -> Option<String> {
    let paths = settings(env).map(|settings| settings.paths).unwrap_or_default();
    let problem = match app {
        App::ClaudeDesktop => setup::problem(&Ok(hotswap_adapters::desktop_setup(&paths)), &[]),
        // Their setups can't make them absent: only their commands can.
        App::ClaudeCode | App::Codex => None,
    };
    let command_found = app.command().is_none() || find_command(env, app, &paths).is_some();
    absence_here(app, problem.as_ref(), command_found)
}

/// How a program exited, as `exit status 1`.
fn exit_status(status: std::process::ExitStatus) -> String {
    status
        .code()
        .map_or_else(|| status.to_string(), |code| format!("exit status {code}"))
}

/// The first line the app's command prints for `--version`.
pub fn version(env: &Env, app: App, paths: &Paths) -> Version {
    let Some(name) = app.command() else {
        return Version::NoCommand;
    };
    let Some(command) = find_command(env, app, paths) else {
        return Version::NotFound;
    };
    let output = Command::new(&command)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            let line = text
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or(name);
            Version::Known(line.to_owned())
        }
        Ok(output) => Version::Unknown(format!("{name} --version: {}", exit_status(output.status))),
        Err(error) => Version::Unknown(format!("{name} --version: {error}")),
    }
}
