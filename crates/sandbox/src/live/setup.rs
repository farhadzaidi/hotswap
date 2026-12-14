//! Starting and stopping a sandbox, the fake services' process, the shell, and the status report.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use hotswap_core::paths::{CODEX_HOME_VAR, HOTSWAP_HOME_VAR, LOCK_FILE, PATH_VAR, SETTINGS_FILE};
use jiff::Timestamp;
use serde_json::json;

use super::root::{HOME_VAR, Root, TMP_FOLDER, runs_in};
use super::stand_in::{
    APP_SERVER, CLAUDE_STAND_IN, CODEX_STAND_IN, HOTSWAP_STAND_IN, INSTALL, LISTEN_FLAG, MANAGED_DAEMON_FLAG,
    NO_SERVICE_FLAG,
};
use super::{SandboxError, io_error};
use crate::guards::guarded_settings;
use crate::services::{AccountSource, FakeAccounts, FakeServices};

/// How long a background process gets to start or stop.
const START_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(20);

/// The names the background processes are recorded under.
const SERVICES_PROCESS: &str = "services";
const DAEMON_PROCESS: &str = "daemon";
const CODEX_DAEMON_PROCESS: &str = "codex-daemon";
/// The variable that names the user's shell.
const SHELL_VAR: &str = "SHELL";

/// Starts a sandbox: its folders and settings, the fake services, the stand-ins, `install --no-service`,
/// and the daemon. Whatever started is stopped again when a later step fails.
pub fn up(dir: Option<PathBuf>) -> Result<Root, SandboxError> {
    let me = std::env::current_exe().map_err(io_error("find the sandbox binary"))?;
    let hotswap = me.with_file_name("hotswap");
    if !hotswap.is_file() {
        return Err(SandboxError::Usage(format!(
            "{} isn't built; run cargo build -p hotswap first",
            hotswap.display()
        )));
    }
    let root = Root::create(dir)?;
    if let Err(error) = start(&root, &me, &hotswap) {
        stop(&root);
        return Err(error);
    }
    Ok(root)
}

fn start(root: &Root, me: &Path, hotswap: &Path) -> Result<(), SandboxError> {
    for folder in [
        root.home().join(".local/bin"),
        root.codex_home(),
        root.hotswap_home(),
        root.bin(),
        root.path().join(TMP_FOLDER),
        root.sessions(),
        root.work(),
        root.pids(),
    ] {
        fs::create_dir_all(&folder).map_err(io_error(format!("create {}", folder.display())))?;
    }
    // Only macOS runs the desktop app, so only there is it installed.
    #[cfg(target_os = "macos")]
    fs::create_dir_all(crate::guards::desktop_stand_in(&root.apps()))
        .map_err(io_error("create the desktop app's stand-in"))?;
    for stand_in in [CLAUDE_STAND_IN, CODEX_STAND_IN, HOTSWAP_STAND_IN] {
        symlink(me, root.bin().join(stand_in)).map_err(io_error("link the stand-ins"))?;
    }
    symlink(hotswap, root.installed_hotswap()).map_err(io_error("link hotswap"))?;
    FakeAccounts::default()
        .save(&root.accounts())
        .map_err(io_error("save the fake accounts"))?;
    start_codex_daemon(root)?;
    let url = start_services(root, me)?;
    write_settings(root, &url)?;
    write_shell_prompts(root)?;

    let install = root
        .command(root.bin().join(HOTSWAP_STAND_IN))
        .args([INSTALL, NO_SERVICE_FLAG])
        .output()
        .map_err(io_error("run hotswap install"))?;
    fs::write(root.path().join("install.out"), &install.stdout).map_err(io_error("save install's output"))?;
    if !install.status.success() {
        return Err(SandboxError::Failed(format!(
            "hotswap install failed: {}",
            String::from_utf8_lossy(&install.stderr).trim()
        )));
    }
    // `install` leaves a daemon started in the background with no output; this one keeps its output.
    shut_down_daemon(root);
    start_daemon(root)
}

/// Starts `sandbox serve` in the background and returns the fake services' URL.
fn start_services(root: &Root, me: &Path) -> Result<String, SandboxError> {
    let log = File::create(root.path().join("services.log")).map_err(io_error("create services.log"))?;
    let child = root
        .command(me)
        .arg(super::DIR_OPTION)
        .arg(root.path())
        .arg(super::SERVE_COMMAND)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(io_error("open services.log"))?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .map_err(io_error("start the fake services"))?;
    root.record_pid(SERVICES_PROCESS, child.id())?;
    wait_for("the fake services to start", || {
        fs::read_to_string(root.services_url()).ok()
    })
}

/// The stand-in Codex daemon in the background. hotswap restarts Codex's daemon after a switch only when
/// a process with the daemon's command line runs.
fn start_codex_daemon(root: &Root) -> Result<(), SandboxError> {
    let socket = format!("unix://{}", root.codex_daemon_socket().display());
    let child = root
        .command(root.bin().join(CODEX_STAND_IN))
        .args([APP_SERVER, LISTEN_FLAG, &socket, MANAGED_DAEMON_FLAG])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(io_error("start the stand-in Codex daemon"))?;
    root.record_pid(CODEX_DAEMON_PROCESS, child.id())
}

/// The fake services, in the foreground until they are stopped.
pub fn serve(root: &Root) -> Result<(), SandboxError> {
    let services =
        FakeServices::start(AccountSource::File(root.accounts())).map_err(io_error("start the fake services"))?;
    let temp = root.services_url().with_extension("new");
    fs::write(&temp, &services.url).map_err(io_error("record the services' URL"))?;
    fs::rename(&temp, root.services_url()).map_err(io_error("record the services' URL"))?;
    println!("fake services at {}", services.url);
    loop {
        thread::park();
    }
}

/// The daemon in the background, with its output in `daemon.out`.
fn start_daemon(root: &Root) -> Result<(), SandboxError> {
    let out = File::options()
        .create(true)
        .append(true)
        .open(root.path().join("daemon.out"))
        .map_err(io_error("create daemon.out"))?;
    let mut child = root
        .command(root.installed_hotswap())
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(out.try_clone().map_err(io_error("open daemon.out"))?)
        .stderr(out)
        .process_group(0)
        .spawn()
        .map_err(io_error("start the daemon"))?;
    root.record_pid(DAEMON_PROCESS, child.id())?;
    // It logs this once it listens and watches the login files. Connecting to find out would leave a
    // failed request in the log.
    let started = format!("daemon: started (pid {})", child.id());
    wait_for("the daemon to start", || {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return Some(Err(SandboxError::Failed(
                "the daemon exited; daemon.out and hotswap.log say why".into(),
            )));
        }
        let log = fs::read_to_string(root.log()).unwrap_or_default();
        log.contains(&started).then_some(Ok(()))
    })?
}

/// Polls `ready` until it has an answer.
fn wait_for<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> Result<T, SandboxError> {
    let deadline = Instant::now() + START_WAIT;
    loop {
        if let Some(answer) = ready() {
            return Ok(answer);
        }
        if Instant::now() > deadline {
            return Err(SandboxError::Failed(format!("timed out waiting for {what}")));
        }
        thread::sleep(POLL);
    }
}

fn write_settings(root: &Root, url: &str) -> Result<(), SandboxError> {
    let mut settings = guarded_settings(&root.apps(), &root.bin().join(CODEX_STAND_IN), url);
    // The sandbox logs every step, and shortens the timings so a scenario runs in seconds.
    settings["debug"]["log"] = json!(true);
    settings["debug"]["settle_seconds"] = json!(2);
    settings["debug"]["early_check_minutes"] = json!(0);
    let text = serde_json::to_string_pretty(&settings).map_err(|error| SandboxError::Failed(error.to_string()))?;
    fs::write(root.hotswap_home().join(SETTINGS_FILE), text).map_err(io_error("write settings.json"))
}

/// Shells started in the sandbox read their startup files from its home, so these mark the prompt.
fn write_shell_prompts(root: &Root) -> Result<(), SandboxError> {
    for (file, prompt) in [
        (".zshrc", "PROMPT='%F{magenta}[sandbox]%f %~ %# '\n"),
        (".bashrc", "PS1='[sandbox] \\w \\$ '\n"),
    ] {
        fs::write(root.home().join(file), prompt).map_err(io_error(format!("write {file}")))?;
    }
    Ok(())
}

/// Stops the sandbox's daemon, fake services, and headless sessions, and with `remove` deletes it.
pub fn down(root: Root, remove: bool) -> Result<(), SandboxError> {
    stop(&root);
    root.unpoint();
    let path = root.path().display().to_string();
    if remove {
        root.remove()?;
        println!("stopped and removed the sandbox at {path}");
    } else {
        println!("stopped the sandbox at {path}");
    }
    Ok(())
}

fn stop(root: &Root) {
    shut_down_daemon(root);
    root.stop_all();
}

/// Asks the daemon to stop, as SIGTERM would, and waits until its process lets go of its lock.
fn shut_down_daemon(root: &Root) {
    if super::ask_daemon_to_stop(&root.socket(), START_WAIT) {
        let lock = root.hotswap_home().join(LOCK_FILE);
        let _ = wait_for("the daemon to stop", || {
            File::open(&lock)
                .is_ok_and(|file| file.try_lock_shared().is_ok())
                .then_some(())
        });
    }
}

/// Starts the user's shell in the sandbox, with a prompt that says so.
pub fn shell(root: &Root) -> Result<ExitCode, SandboxError> {
    let program = std::env::var_os(SHELL_VAR).unwrap_or_else(|| "/bin/sh".into());
    let mut command = inside(root, &program);
    command.env(SHELL_VAR, &program);
    println!("entering the sandbox at {}; exit to leave", root.path().display());
    let status = command.status().map_err(io_error("start the shell"))?;
    println!("left the sandbox");
    Ok(ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)))
}

/// Runs a program in the sandbox in place of this process, as it would run in `sandbox shell`. Returns
/// only when the program couldn't start.
pub fn exec(root: &Root, program: &str, args: &[String]) -> SandboxError {
    let error = inside(root, program).args(args).exec();
    io_error(format!("run {program}"))(error)
}

/// `program` with the sandbox's environment, the stand-ins first on the outer `PATH` so the user's own
/// tools still run, and the terminal's settings.
fn inside(root: &Root, program: impl AsRef<OsStr>) -> Command {
    let mut path = root.bin().into_os_string();
    if let Some(outer) = std::env::var_os(PATH_VAR) {
        path.push(":");
        path.push(outer);
    }
    let mut command = root.command(program);
    command.env(PATH_VAR, path);
    for name in ["TERM", "COLORTERM", "LANG", "LC_ALL", "LC_CTYPE"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
}

/// Where everything is, the fake accounts, and the apps' active logins.
pub fn describe(root: &Root) -> String {
    let process = |name: &str| match root.pid(name) {
        Some(pid) if runs_in(pid, root.path()) => format!("running (pid {pid})"),
        _ => String::from("stopped"),
    };
    let url = fs::read_to_string(root.services_url()).unwrap_or_default();
    let mut text = format!("sandbox {}\n", root.path().display());
    for (label, value) in [
        (HOME_VAR, root.home().display().to_string()),
        (HOTSWAP_HOME_VAR, root.hotswap_home().display().to_string()),
        (CODEX_HOME_VAR, root.codex_home().display().to_string()),
        ("stand-ins", root.bin().display().to_string()),
        ("log", root.log().display().to_string()),
        ("services", format!("{url} {}", process(SERVICES_PROCESS))),
        ("daemon", process(DAEMON_PROCESS)),
        ("codex daemon", process(CODEX_DAEMON_PROCESS)),
    ] {
        let _ = writeln!(text, "  {label:<13} {value}");
    }
    let now = Timestamp::now();
    let accounts = FakeAccounts::load(&root.accounts()).unwrap_or_default();
    text.push_str("fake accounts\n");
    if accounts.iter().next().is_none() {
        text.push_str("  none; add one with sandbox account add\n");
    }
    for account in accounts.iter() {
        let _ = writeln!(text, "  {}", super::commands::account_line(account, now));
    }
    let homes = root.app_homes();
    let _ = writeln!(
        text,
        "active logins\n  claude-code   {}\n  desktop chat  {}\n  codex         {}",
        homes.claude_code_active().as_deref().unwrap_or("none"),
        homes.claude_desktop_chat().as_deref().unwrap_or("none"),
        homes.codex_active().as_deref().unwrap_or("none"),
    );
    text
}
