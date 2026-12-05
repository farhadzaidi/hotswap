//! What the `claude` stand-in plays for remote, keeping its files where Claude Code keeps them for the
//! config `CLAUDE_CONFIG_DIR` names, or `~/.claude`: status files in `sessions/<pid>.json`, job records in
//! `jobs/<job ID>/state.json`, and its background process in `daemon.status.json`, which exits once no
//! background session of its config runs.
//!
//! - `claude auth login` and `claude auth logout` sign the config folder in and out;
//! - `claude --bg [--resume <id>] <flags> <message>` prints `backgrounded · <job ID>` and starts a
//!   background session, connected with `--remote-control`, which runs until it is stopped; with flags, it
//!   refuses a session whose job record is still there, which Claude Code would copy;
//! - `claude stop <job>`, `claude rm <job>`, `claude agents --json`, and `claude attach <job>`;
//! - `claude session <name>` is an interactive session in your own config, with a conversation and
//!   without a terminal, which runs until it is stopped.

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::Duration;

use hotswap_core::paths::{CLAUDE_FOLDER, CLAUDE_JSON_FILE};
use hotswap_core::remote::command::CONFIG_VARIABLE;
use hotswap_core::remote::moves::short_id;
use serde_json::{Value, json};

use super::root::Root;
use super::stand_in::CLAUDE_STAND_IN;
use super::{SandboxError, io_error};
use crate::logins::{CLAUDE_ACCOUNT_KEY, claude_account};
use crate::world::BACKGROUND_KIND;

/// The stand-in's own commands that play a background session and Claude Code's background process, and
/// what tells a background session it is connected.
pub(super) const BACKGROUND_COMMAND: &str = "background";
pub(super) const DAEMON_COMMAND: &str = "daemon-stand-in";
pub(super) const CONNECTED: &str = "connected";
/// The config's folders of session status files and of job records.
const SESSIONS_FOLDER: &str = "sessions";
const JOBS_FOLDER: &str = "jobs";

/// The config folder `CLAUDE_CONFIG_DIR` names, or your own.
pub(super) fn config(root: &Root) -> PathBuf {
    std::env::var_os(CONFIG_VARIABLE).map_or_else(|| root.home().join(CLAUDE_FOLDER), PathBuf::from)
}

/// The config's `.claude.json`: the remote config keeps it inside the folder, your own beside it.
fn claude_json(root: &Root, config: &Path) -> PathBuf {
    if config == root.home().join(CLAUDE_FOLDER) {
        root.home().join(CLAUDE_JSON_FILE)
    } else {
        config.join(CLAUDE_JSON_FILE)
    }
}

fn read_json(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| json!({}))
}

fn write_json(path: &Path, value: &Value) -> Result<(), SandboxError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(io_error("create a folder"))?;
    }
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, value.to_string())
        .and_then(|()| fs::rename(&temporary, path))
        .map_err(io_error("write a file"))
}

/// Signs the config folder in to the account: `oauthAccount` in its `.claude.json`, beside its other keys.
pub(super) fn signs_in(root: &Root, handle: &str, email: &str) -> Result<(), SandboxError> {
    let path = claude_json(root, &config(root));
    let mut file = read_json(&path);
    file[CLAUDE_ACCOUNT_KEY] = claude_account(handle, email);
    write_json(&path, &file)
}

/// `claude auth logout`.
pub(super) fn signs_out(root: &Root) -> Result<ExitCode, SandboxError> {
    let path = claude_json(root, &config(root));
    let mut file = read_json(&path);
    if let Some(file) = file.as_object_mut() {
        file.remove(CLAUDE_ACCOUNT_KEY);
    }
    write_json(&path, &file)?;
    Ok(ExitCode::SUCCESS)
}

/// `claude --bg …`: starts the session in a process of its own and returns at once, as Claude Code does.
pub(super) fn start_background(root: &Root, args: &[&str]) -> Result<ExitCode, SandboxError> {
    let config = config(root);
    let (resume, flags) = match args {
        ["--resume", id, flags @ .., _message] => (Some(*id), flags),
        [flags @ .., _message] => (None, flags),
        [] => (None, &[][..]),
    };
    let id = resume.map_or_else(
        || {
            let n = std::process::id();
            format!("{n:08x}-0000-4000-8000-{n:012x}")
        },
        str::to_owned,
    );
    let job = short_id(&id).to_owned();
    let record = config.join(JOBS_FOLDER).join(&job).join("state.json");
    let saved = record.exists().then(|| read_json(&record));
    if !flags.is_empty() && saved.is_some() {
        return Err(SandboxError::Usage(format!(
            "background session {job} keeps its own saved options, so the flags would start a copy"
        )));
    }
    let flags: Vec<String> = if flags.is_empty() {
        saved
            .as_ref()
            .and_then(|saved| saved["respawnFlags"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|flag| flag.as_str().map(str::to_owned))
            .collect()
    } else {
        flags.iter().map(|flag| (*flag).to_owned()).collect()
    };
    let name = flags
        .windows(2)
        .find(|pair| pair[0] == "--name")
        .map(|pair| pair[1].clone());
    write_json(
        &record,
        &json!({"sessionId": id, "name": name, "respawnFlags": flags, "state": "done"}),
    )?;
    background_process(root, &config)?;
    let connected = if flags.iter().any(|flag| flag == "--remote-control") {
        CONNECTED
    } else {
        "local"
    };
    let child = Command::new(root.bin().join(CLAUDE_STAND_IN))
        .args([
            BACKGROUND_COMMAND,
            &id,
            &job,
            name.as_deref().unwrap_or(&job),
            connected,
        ])
        .env(CONFIG_VARIABLE, &config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own process group, so it outlives the command that started it, as Claude Code's does.
        .process_group(0)
        .spawn()
        .map_err(io_error("start the background session"))?;
    root.record_pid(&format!("claude-bg-{id}"), child.id())?;
    match name {
        Some(name) => println!("backgrounded · {job} · {name}"),
        None => println!("backgrounded · {job}"),
    }
    Ok(ExitCode::SUCCESS)
}

/// Claude Code's background process for the config: started when it doesn't run, and named in
/// `daemon.status.json`.
fn background_process(root: &Root, config: &Path) -> Result<(), SandboxError> {
    let status = config.join("daemon.status.json");
    if read_json(&status)["supervisorPid"].as_u64().is_some_and(runs) {
        return Ok(());
    }
    let child = Command::new(root.bin().join(CLAUDE_STAND_IN))
        .arg(DAEMON_COMMAND)
        .env(CONFIG_VARIABLE, config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(io_error("start the background process"))?;
    root.record_pid(&format!("claude-daemon-{}", child.id()), child.id())?;
    write_json(&status, &json!({"supervisorPid": child.id()}))
}

/// A background session: its status file, until it is stopped.
pub(super) fn background(
    root: &Root,
    id: &str,
    job: &str,
    name: &str,
    connected: bool,
) -> Result<ExitCode, SandboxError> {
    let pid = std::process::id();
    let connection = connected.then(|| format!("session_{job}"));
    write_status(
        &config(root),
        pid,
        id,
        name,
        BACKGROUND_KIND,
        Some(job),
        connection.as_deref(),
    )?;
    run_until_stopped()
}

/// How long the background process stays with no background session before it exits. Claude Code's
/// waits 5 seconds; a shorter wait keeps the tests quick.
const DAEMON_IDLE: Duration = Duration::from_secs(2);
/// How often the background process looks for running sessions.
const DAEMON_POLL: Duration = Duration::from_millis(250);

/// The process that plays Claude Code's background process: it runs until a signal ends it, or until no
/// background session of its config has run for a while, as Claude Code's exits when idle.
pub(super) fn daemon(root: &Root) -> ExitCode {
    let sessions = config(root).join(SESSIONS_FOLDER);
    let mut idle = Duration::ZERO;
    while idle < DAEMON_IDLE {
        thread::sleep(DAEMON_POLL);
        let busy = fs::read_dir(&sessions).into_iter().flatten().flatten().any(|entry| {
            let status = read_json(&entry.path());
            status["kind"] == BACKGROUND_KIND && status["pid"].as_u64().is_some_and(runs)
        });
        idle = if busy { Duration::ZERO } else { idle + DAEMON_POLL };
    }
    ExitCode::SUCCESS
}

/// Whether a process runs on the pid.
fn runs(pid: u64) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// `claude stop <job>`: stops the background session and removes its status file.
pub(super) fn stop(root: &Root, job: &str) -> Result<ExitCode, SandboxError> {
    let sessions = config(root).join(SESSIONS_FOLDER);
    for entry in fs::read_dir(&sessions).into_iter().flatten().flatten() {
        let status = read_json(&entry.path());
        if status["jobId"] == job {
            if let Some(pid) = status["pid"].as_u64() {
                let _ = Command::new("kill").arg(pid.to_string()).status();
            }
            let _ = fs::remove_file(entry.path());
            println!("stopped {job}");
            return Ok(ExitCode::SUCCESS);
        }
    }
    Err(SandboxError::Usage(format!("No job matching '{job}'")))
}

/// `claude rm <job>`: removes the job record; the conversation stays.
pub(super) fn remove(root: &Root, job: &str) -> Result<ExitCode, SandboxError> {
    let folder = config(root).join(JOBS_FOLDER).join(job);
    if !folder.exists() {
        return Err(SandboxError::Usage(format!("No job matching '{job}'")));
    }
    fs::remove_dir_all(&folder).map_err(io_error("remove a job record"))?;
    println!("removed {job}");
    Ok(ExitCode::SUCCESS)
}

/// `claude agents --json`: starts the background process when it is gone, as any client does.
pub(super) fn agents(root: &Root) -> Result<ExitCode, SandboxError> {
    background_process(root, &config(root))?;
    println!("[]");
    Ok(ExitCode::SUCCESS)
}

/// `claude attach <job>`: says what it shows, and returns, as Ctrl+Z would.
pub(super) fn attach(root: &Root, job: &str) -> ExitCode {
    println!("attached {job} on {}", config(root).display());
    ExitCode::SUCCESS
}

/// A session in your own config, with a conversation, without a terminal, until it is stopped.
pub(super) fn session(root: &Root, name: &str) -> Result<ExitCode, SandboxError> {
    let pid = std::process::id();
    let id = format!("{pid:08x}-0000-4000-8000-{pid:012x}");
    let yours = root.home().join(CLAUDE_FOLDER);
    let transcript = yours.join("projects").join("-sandbox").join(format!("{id}.jsonl"));
    fs::create_dir_all(transcript.parent().unwrap_or(&yours)).map_err(io_error("create the projects folder"))?;
    fs::write(&transcript, "{}\n").map_err(io_error("write the transcript"))?;
    write_status(&yours, pid, &id, name, "interactive", None, None)?;
    run_until_stopped()
}

fn write_status(
    config: &Path,
    pid: u32,
    id: &str,
    name: &str,
    kind: &str,
    job: Option<&str>,
    connection: Option<&str>,
) -> Result<(), SandboxError> {
    let mut status = json!({
        "pid": pid,
        "sessionId": id,
        "cwd": std::env::current_dir().unwrap_or_default(),
        "kind": kind,
        "name": name,
        "status": "idle",
    });
    if let Some(job) = job {
        status["jobId"] = json!(job);
    }
    if let Some(connection) = connection {
        status["bridgeSessionId"] = json!(connection);
    }
    write_json(&config.join(SESSIONS_FOLDER).join(format!("{pid}.json")), &status)
}

/// Runs until a signal ends the process. A status file left behind names a process that is gone, which
/// hotswap leaves out, as it does for Claude Code's.
fn run_until_stopped() -> Result<ExitCode, SandboxError> {
    super::until_stopped()
}
