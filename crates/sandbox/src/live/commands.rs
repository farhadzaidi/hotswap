//! The commands that drive a running sandbox: fake accounts and their usage, sign-ins, sessions that end
//! turns and hit limits, and hotswap itself.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::{Duration, Instant};

use hotswap_core::model::{App, Service};
use hotswap_core::paths::CLAUDE_FOLDER;
use hotswap_core::session::hook::SESSION_ID_VAR;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::root::Root;
use super::stand_in::{CLAUDE_STAND_IN, HEADLESS_FLAG, HOTSWAP_STAND_IN};
use super::{SandboxError, io_error};
use crate::services::{FakeAccount, FakeAccounts, FakeReset, FakeWindow};
use crate::world::{RATE_LIMIT_REACHED, codex_limit_line};

const MILLIS_PER_MINUTE: f64 = 60_000.0;

/// The hook events a session's turn ends with: as it should, or at a usage limit.
const STOP_EVENT: &str = "stop";
const STOP_FAILURE_EVENT: &str = "stop-failure";
/// The variable that says how Claude Code was started, and what it says in a headless session.
const ENTRYPOINT_VAR: &str = "CLAUDE_CODE_ENTRYPOINT";
const HEADLESS_ENTRYPOINT: &str = "sdk-cli";

/// What a command did: the text to show, and for a hook, how it ended.
pub struct Outcome {
    pub text: String,
    pub hook: Option<HookRun>,
    /// The exit code of the hotswap command it ran.
    pub code: Option<i32>,
}

impl Outcome {
    fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            hook: None,
            code: None,
        }
    }

    pub fn exit_code(&self) -> ExitCode {
        match self.code {
            Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
            None => ExitCode::SUCCESS,
        }
    }
}

/// How one run of the real hook client ended.
#[derive(Debug, Clone)]
pub struct HookRun {
    /// `None` when a signal ended it.
    pub code: Option<i32>,
    /// What it wrote to standard error: the wake, if any.
    pub wake: String,
    pub took: Duration,
}

/// Runs one control command.
pub fn execute(root: &Root, args: &[String]) -> Result<Outcome, SandboxError> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["account", "add", service, name, options @ ..] => add_account(root, service, name, options),
        ["usage", name, changes @ ..] => set_usage(root, name, changes),
        ["rate-limit", name, seconds] => {
            let seconds: i64 = seconds
                .parse()
                .map_err(|_| usage_error("rate-limit <name> <seconds>"))?;
            edit_account(root, name, |account, now| {
                account.rate_limited_until = Some(now + SignedDuration::from_secs(seconds));
            })
        }
        ["reject", name] => edit_account(root, name, |account, _| account.rejected = true),
        ["resets", name, specs @ ..] => {
            let resets = specs
                .iter()
                .map(|spec| parse_reset(spec))
                .collect::<Option<Vec<FakeReset>>>()
                .ok_or_else(|| usage_error("resets <name> [<id>:<type>[:<count>[:<reason>]]]..."))?;
            edit_account(root, name, |account, _| account.resets = resets)
        }
        ["login-as", name] => {
            find_account(root, name)?;
            fs::write(root.login_as(), name).map_err(io_error("record whom to sign in to"))?;
            Ok(Outcome::text(format!(
                "`claude auth login` and `codex login` sign in to {name}\n"
            )))
        }
        ["signin", app, name] => sign_in(root, parse_app(app)?, name),
        ["signout", app] => sign_out(root, parse_app(app)?),
        ["session", "start", id, options @ ..] => start_session(root, id, options),
        ["session", "turn-end", id, options @ ..] => {
            let session = Session::load_or_start(root, id)?;
            if options.contains(&"--note") {
                append_line(&session.transcript, &limit_note(id, &session.transcript))?;
            }
            claude_hook(root, id, &session, STOP_EVENT)
        }
        ["session", "fail", id] => claude_hook(root, id, &Session::load_or_start(root, id)?, STOP_FAILURE_EVENT),
        ["session", "end", id] => {
            root.stop(&headless_pid_name(id));
            Ok(Outcome::text(format!("headless session {id} ended\n")))
        }
        ["codex", "turn-end", thread, options @ ..] => codex_turn_end(root, thread, options.contains(&"--limit")),
        ["codex", "limit", thread] => {
            append_line(
                &rollout(root, thread)?,
                &codex_limit_line(Timestamp::now(), RATE_LIMIT_REACHED),
            )?;
            Ok(Outcome::text(format!(
                "Codex recorded a usage limit in thread {thread}'s rollout and ran no hook\n"
            )))
        }
        ["list", rest @ ..] => hotswap(root, &[&["list"], rest].concat()),
        ["hotswap", rest @ ..] => hotswap(root, rest),
        ["log"] => Ok(Outcome::text(fs::read_to_string(root.log()).unwrap_or_default())),
        ["log", "-f"] => {
            let status = std::process::Command::new("tail")
                .args(["-n", "20", "-F"])
                .arg(root.log())
                .status()
                .map_err(io_error("follow the log"))?;
            Ok(Outcome {
                code: status.code(),
                ..Outcome::text("")
            })
        }
        _ => Err(SandboxError::Usage(format!(
            "unknown command `{}`; run sandbox help",
            args.join(" ")
        ))),
    }
}

/// A banked reset written `<id>:<type>[:<count>[:<reason>]]`: one of it unless a count is given, usable now
/// unless a reason it can't be is given.
fn parse_reset(spec: &str) -> Option<FakeReset> {
    let mut parts = spec.split(':');
    let (id, kind) = (parts.next()?, parts.next()?);
    let count = parts.next().map_or(Some(1), |count| count.parse().ok())?;
    let blocked = parts.next().map(str::to_owned);
    if id.is_empty() || kind.is_empty() || parts.next().is_some() {
        return None;
    }
    Some(FakeReset {
        blocked,
        ..FakeReset::full(id, kind, count)
    })
}

fn usage_error(usage: &str) -> SandboxError {
    SandboxError::Usage(format!("usage: sandbox {usage}"))
}

fn parse_app(app: &str) -> Result<App, SandboxError> {
    app.parse()
        .map_err(|_| SandboxError::Usage(format!("{app} isn't an app: claude-code, claude-desktop, or codex")))
}

fn add_account(root: &Root, service: &str, name: &str, options: &[&str]) -> Result<Outcome, SandboxError> {
    let service: Service = service
        .parse()
        .map_err(|_| usage_error("account add <anthropic|openai> <name> [--email <email>]"))?;
    // hotswap names a new account after its display name, which the fake services make the handle.
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) {
        return Err(SandboxError::Usage(
            "a fake account's name is lowercase letters and digits, so hotswap names it the same".into(),
        ));
    }
    let email = match options {
        [] => format!("{name}@example.com"),
        ["--email", email] => (*email).to_owned(),
        _ => return Err(usage_error("account add <anthropic|openai> <name> [--email <email>]")),
    };
    let mut accounts = load_accounts(root)?;
    if accounts.iter().any(|account| account.handle == name) {
        return Err(SandboxError::Usage(format!(
            "there is already a fake account named {name}"
        )));
    }
    let now = Timestamp::now();
    let account = FakeAccount::new(service, name, &email, now);
    let line = account_line(&account, now);
    accounts.put(account);
    save_accounts(root, &accounts)?;
    Ok(Outcome::text(format!("added {line}\n")))
}

fn set_usage(root: &Root, name: &str, changes: &[&str]) -> Result<Outcome, SandboxError> {
    let usage = "usage <name> [5h=<percent>] [wk=<percent>] [--reset <minutes>]";
    let (mut five_hour, mut weekly, mut reset) = (None, None, None);
    let mut changes = changes.iter();
    while let Some(change) = changes.next() {
        let percent = |text: &str| text.parse::<f64>().map_err(|_| usage_error(usage));
        if let Some(value) = change.strip_prefix("5h=") {
            five_hour = Some(percent(value)?);
        } else if let Some(value) = change.strip_prefix("wk=") {
            weekly = Some(percent(value)?);
        } else if *change == "--reset" {
            let minutes: f64 = changes
                .next()
                .and_then(|m| m.parse().ok())
                .ok_or_else(|| usage_error(usage))?;
            #[expect(clippy::cast_possible_truncation, reason = "milliseconds are fine enough")]
            let millis = (minutes * MILLIS_PER_MINUTE).round() as i64;
            reset = Some(SignedDuration::from_millis(millis));
        } else {
            return Err(usage_error(usage));
        }
    }
    let both = five_hour.is_none() && weekly.is_none();
    edit_account(root, name, |account, now| {
        let fresh = FakeAccount::new(account.service, name, &account.email, now);
        for (window, used, default) in [
            (&mut account.five_hour, five_hour, fresh.five_hour),
            (&mut account.weekly, weekly, fresh.weekly),
        ] {
            if let Some(used) = used {
                window.used = used;
            }
            let named = used.is_some() || both;
            match reset {
                Some(reset) if named => window.resets_at = Some(now + reset),
                // A window past its reset starts again when it is used.
                _ if window.resets_at.is_none_or(|at| at <= now) && used.is_some() => {
                    window.resets_at = default.resets_at;
                }
                _ => {}
            }
        }
    })
}

/// Changes the named fake account and shows it.
fn edit_account(
    root: &Root,
    name: &str,
    change: impl FnOnce(&mut FakeAccount, Timestamp),
) -> Result<Outcome, SandboxError> {
    let mut accounts = load_accounts(root)?;
    let service = find_in(&accounts, name)?.service;
    let now = Timestamp::now();
    let account = accounts.get_mut(service, name).ok_or_else(|| no_account(name))?;
    change(account, now);
    let line = account_line(account, now);
    save_accounts(root, &accounts)?;
    Ok(Outcome::text(format!("{line}\n")))
}

fn load_accounts(root: &Root) -> Result<FakeAccounts, SandboxError> {
    FakeAccounts::load(&root.accounts()).map_err(io_error("read the fake accounts"))
}

fn save_accounts(root: &Root, accounts: &FakeAccounts) -> Result<(), SandboxError> {
    accounts
        .save(&root.accounts())
        .map_err(io_error("save the fake accounts"))
}

fn find_in<'a>(accounts: &'a FakeAccounts, name: &str) -> Result<&'a FakeAccount, SandboxError> {
    accounts
        .iter()
        .find(|account| account.handle == name)
        .ok_or_else(|| no_account(name))
}

/// The named fake account.
pub fn find_account(root: &Root, name: &str) -> Result<FakeAccount, SandboxError> {
    find_in(&load_accounts(root)?, name).cloned()
}

fn no_account(name: &str) -> SandboxError {
    SandboxError::Usage(format!(
        "there is no fake account named {name}; add it with sandbox account add"
    ))
}

/// One line about a fake account: its service, name, email, and usage.
pub fn account_line(account: &FakeAccount, now: Timestamp) -> String {
    let window = |label: &str, window: FakeWindow| {
        let reset = match window.resets_at {
            Some(at) if at > now => format!("resets in {}", short_duration(at.duration_since(now))),
            _ => String::from("no reset"),
        };
        format!("{label} {}% ({reset})", window.used)
    };
    let mut line = format!(
        "{} {} <{}>: {}, {}",
        account.service,
        account.handle,
        account.email,
        window("5h", account.five_hour),
        window("wk", account.weekly),
    );
    if let Some(until) = account.rate_limited_until.filter(|&until| until > now) {
        let _ = write!(line, ", rate-limited for {}", short_duration(until.duration_since(now)));
    }
    if account.rejected {
        line.push_str(", rejected");
    }
    for reset in &account.resets {
        let _ = write!(line, ", reset {} {} x{}", reset.id, reset.kind, reset.count);
        if let Some(blocked) = &reset.blocked {
            let _ = write!(line, " ({blocked})");
        }
    }
    line
}

/// A span in its largest unit that still shows at least two of it: `90s`, `5m`, `3h`.
fn short_duration(span: SignedDuration) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const TWO_MINUTES: i64 = 2 * MINUTE;
    const TWO_HOURS: i64 = 2 * HOUR;
    let seconds = span.as_secs();
    match seconds {
        ..TWO_MINUTES => format!("{seconds}s"),
        TWO_MINUTES..TWO_HOURS => format!("{}m", seconds / MINUTE),
        _ => format!("{}h", seconds / HOUR),
    }
}

fn sign_in(root: &Root, app: App, name: &str) -> Result<Outcome, SandboxError> {
    let account = find_account(root, name)?;
    if account.service != app.service() {
        return Err(SandboxError::Usage(format!(
            "{name} is a {} account, and {app} signs in to {} accounts",
            account.service,
            app.service()
        )));
    }
    let homes = root.app_homes();
    match app {
        App::ClaudeCode => homes.claude_code_signs_in(name, &account.email),
        App::Codex => homes.codex_signs_in(name, &account.email),
        App::ClaudeDesktop => homes.claude_desktop_signs_in(name).and_then(|entries| {
            // Kept so a scenario can check that a switch restores the entries as they were.
            fs::create_dir_all(root.desktop_logins())?;
            fs::write(
                root.desktop_logins().join(format!("{name}.json")),
                Value::Object(entries).to_string(),
            )
        }),
    }
    .map_err(io_error("write the login"))?;
    Ok(Outcome::text(format!("{app} signed in to {name} by itself\n")))
}

fn sign_out(root: &Root, app: App) -> Result<Outcome, SandboxError> {
    let homes = root.app_homes();
    match app {
        App::ClaudeCode => homes.claude_code_signs_out(),
        App::Codex => homes.codex_signs_out(),
        // Signing out in the app ends the session; what the sandbox plays is chat losing its session.
        App::ClaudeDesktop => homes.claude_desktop_chat_signs_out(),
    }
    .map_err(io_error("remove the login"))?;
    Ok(Outcome::text(format!("{app} signed out by itself\n")))
}

/// A fake Claude Code session.
#[derive(Debug, Serialize, Deserialize)]
struct Session {
    transcript: PathBuf,
    /// Whether a headless process stands in for it.
    headless: bool,
}

impl Session {
    fn file(root: &Root, id: &str) -> PathBuf {
        root.sessions().join(format!("{id}.json"))
    }

    fn load_or_start(root: &Root, id: &str) -> Result<Self, SandboxError> {
        match fs::read(Self::file(root, id)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| SandboxError::Failed(error.to_string())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::start(root, id, false),
            Err(error) => Err(io_error("read the session")(error)),
        }
    }

    fn start(root: &Root, id: &str, headless: bool) -> Result<Self, SandboxError> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(SandboxError::Usage(
                "a session id is letters, digits, `-`, and `_`".into(),
            ));
        }
        let projects = root.home().join(CLAUDE_FOLDER).join("projects/sandbox");
        fs::create_dir_all(&projects).map_err(io_error("create the transcripts folder"))?;
        let session = Self {
            transcript: projects.join(format!("{id}.jsonl")),
            headless,
        };
        fs::write(&session.transcript, b"").map_err(io_error("start the transcript"))?;
        let saved = serde_json::to_vec(&session).map_err(|error| SandboxError::Failed(error.to_string()))?;
        fs::write(Self::file(root, id), saved).map_err(io_error("save the session"))?;
        Ok(session)
    }
}

fn headless_pid_name(id: &str) -> String {
    format!("headless-{id}")
}

fn start_session(root: &Root, id: &str, options: &[&str]) -> Result<Outcome, SandboxError> {
    let starter = match options {
        [] => None,
        ["--headless", "--starter", starter] | ["--starter", starter, "--headless"] => Some(*starter),
        _ => return Err(usage_error("session start <id> [--headless --starter <id>]")),
    };
    Session::start(root, id, starter.is_some())?;
    let Some(starter) = starter else {
        return Ok(Outcome::text(format!("session {id} started\n")));
    };
    // A headless Claude Code process starts with the starting session's id in its environment.
    let child = root
        .command(root.bin().join(CLAUDE_STAND_IN))
        .args([HEADLESS_FLAG, "--session-id", id])
        .env(SESSION_ID_VAR, starter)
        .env(ENTRYPOINT_VAR, HEADLESS_ENTRYPOINT)
        .current_dir(root.work())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(io_error("start the headless session"))?;
    root.record_pid(&headless_pid_name(id), child.id())?;
    Ok(Outcome::text(format!(
        "headless session {id} started by {starter} (pid {})\n",
        child.id()
    )))
}

/// A usage-limit note as Claude Code adds it to a session, with an id of its own.
fn limit_note(id: &str, transcript: &Path) -> Value {
    let count = fs::read_to_string(transcript).map_or(0, |text| text.lines().count());
    json!({
        "type": "user",
        "isMeta": true,
        "message": {"role": "user", "content": "[Usage limit reached ∙ resets 5pm]"},
        "uuid": format!("note-{id}-{count}"),
        "timestamp": Timestamp::now(),
    })
}

fn append_line(path: &Path, entry: &impl std::fmt::Display) -> Result<(), SandboxError> {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(io_error("open the transcript"))?;
    writeln!(file, "{entry}").map_err(io_error("write the transcript"))
}

/// Runs the real Claude Code hook for the session, as Claude Code would.
fn claude_hook(root: &Root, id: &str, session: &Session, event: &str) -> Result<Outcome, SandboxError> {
    let mut env = vec![(SESSION_ID_VAR, id.to_owned())];
    if session.headless {
        let pid = root
            .pid(&headless_pid_name(id))
            .ok_or_else(|| SandboxError::Usage(format!("headless session {id} has no process")))?;
        env.extend([
            (ENTRYPOINT_VAR, HEADLESS_ENTRYPOINT.to_owned()),
            ("CLAUDE_PID", pid.to_string()),
        ]);
    }
    let input = json!({
        "session_id": id,
        "transcript_path": session.transcript,
        "cwd": root.work(),
        "hook_event_name": if event == STOP_EVENT { "Stop" } else { "StopFailure" },
    });
    run_hook(root, &["claude-code", event], &input, &env)
}

fn codex_turn_end(root: &Root, thread: &str, limit: bool) -> Result<Outcome, SandboxError> {
    let transcript = rollout(root, thread)?;
    if limit {
        append_line(&transcript, &codex_limit_line(Timestamp::now(), RATE_LIMIT_REACHED))?;
    }
    append_line(
        &transcript,
        &json!({"timestamp": Timestamp::now().to_string(), "type": "event_msg", "payload": {"type": "task_complete"}}),
    )?;
    let input = json!({
        "session_id": thread,
        "transcript_path": transcript,
        "cwd": root.work(),
        "hook_event_name": "Stop",
    });
    run_hook(root, &["codex", STOP_EVENT], &input, &[])
}

/// The thread's rollout, named and placed as Codex does: the one it already writes, else a new one in
/// today's folder, since a thread keeps writing to the folder of the day it started.
fn rollout(root: &Root, thread: &str) -> Result<PathBuf, SandboxError> {
    let sessions = root.codex_home().join("sessions");
    let ending = format!("-{thread}.jsonl");
    if let Some(found) = find_file(&sessions, &|name: &str| {
        name.starts_with("rollout-") && name.ends_with(&ending)
    }) {
        return Ok(found);
    }
    let now = Timestamp::now().to_zoned(TimeZone::UTC);
    let folder = sessions.join(now.strftime("%Y/%m/%d").to_string());
    fs::create_dir_all(&folder).map_err(io_error("create Codex's sessions folder"))?;
    Ok(folder.join(format!("rollout-{}{ending}", now.strftime("%Y-%m-%dT%H-%M-%S"))))
}

/// The first file at any depth below `folder` whose name matches.
fn find_file(folder: &Path, matches: &dyn Fn(&str) -> bool) -> Option<PathBuf> {
    for entry in fs::read_dir(folder).ok()?.flatten() {
        let path = entry.path();
        let found = if path.is_dir() {
            find_file(&path, matches)
        } else {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(matches)
                .then_some(path)
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// Runs `hotswap hook <args>` with `input` on standard input and no terminal, and reports how it ended.
fn run_hook(root: &Root, args: &[&str], input: &Value, env: &[(&str, String)]) -> Result<Outcome, SandboxError> {
    let started = Instant::now();
    let mut child = root
        .command(root.installed_hotswap())
        .arg("hook")
        .args(args)
        .envs(env.iter().map(|(name, value)| (*name, value)))
        .current_dir(root.work())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(io_error("run the hook"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A hook that exits before reading its input has answered already.
        let _ = stdin.write_all(input.to_string().as_bytes());
    }
    let output = child.wait_with_output().map_err(io_error("wait for the hook"))?;
    let hook = HookRun {
        code: output.status.code(),
        wake: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        took: started.elapsed(),
    };
    let mut text = match hook.code {
        Some(code) => format!("hook exited {code} after {:.1}s\n", hook.took.as_secs_f64()),
        None => String::from("hook was killed\n"),
    };
    if !hook.wake.is_empty() {
        let _ = writeln!(text, "wake: {}", hook.wake);
    }
    Ok(Outcome {
        text,
        hook: Some(hook),
        code: None,
    })
}

/// Runs a hotswap command through the sandbox's guarded `hotswap`.
fn hotswap(root: &Root, args: &[&str]) -> Result<Outcome, SandboxError> {
    let output = root
        .command(root.bin().join(HOTSWAP_STAND_IN))
        .args(args)
        .current_dir(root.work())
        .stdin(Stdio::null())
        .output()
        .map_err(io_error("run hotswap"))?;
    Ok(Outcome {
        text: format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
        hook: None,
        code: output.status.code(),
    })
}
