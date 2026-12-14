//! A throwaway machine for the real binary: a temporary `HOME` and `HOTSWAP_HOME`, settings that keep
//! logins in files and send every service call to a local fake server, app paths that lead nowhere, and
//! fake `claude`, `codex`, and `systemctl` commands. Nothing a test runs can reach the real home folder.

// Each test uses a different part of the support, and a setup step that fails should fail its test.
#![allow(dead_code, clippy::unwrap_used)]

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hotswap_core::model::Service;
use hotswap_protocol::frame::read_frame;
use hotswap_protocol::reply::DaemonMessage;
use hotswap_sandbox::guards::{desktop_stand_in, guarded_settings};
use hotswap_sandbox::live::ask_daemon_to_stop;
use hotswap_sandbox::logins::{self, AppHomes};
use hotswap_sandbox::services::{AccountSource, FakeAccounts, FakeReset, FakeServices};
use jiff::Timestamp;
use serde_json::{Value, json};
use tempfile::TempDir;

/// One account at a fake service, named by its handle: tokens, IDs, and email all derive from it.
#[derive(Debug, Clone, Copy)]
pub struct Account(pub &'static str);

impl Account {
    pub fn email(self) -> String {
        format!("{}@example.com", self.0)
    }
}

/// The fake Anthropic and OpenAI, on one local port. Each account's usage can be set.
pub struct Services {
    accounts: Arc<Mutex<FakeAccounts>>,
    servers: FakeServices,
    pub url: String,
}

impl Services {
    fn start() -> Self {
        let accounts = Arc::default();
        let servers = FakeServices::start(AccountSource::Memory(Arc::clone(&accounts))).unwrap();
        Self {
            url: servers.url.clone(),
            accounts,
            servers,
        }
    }

    /// Adds the account at both services, or changes its usage: the 5-hour and weekly percentages.
    pub fn set_usage(&self, account: Account, five_hour: f64, weekly: f64) {
        self.accounts
            .lock()
            .unwrap()
            .set_usage(account.0, five_hour, weekly, Timestamp::now());
    }

    /// The account's banked resets at both services. The account must have been added.
    pub fn set_resets(&self, account: Account, resets: &[FakeReset]) {
        let mut accounts = self.accounts.lock().unwrap();
        for service in [Service::Anthropic, Service::OpenAi] {
            accounts.get_mut(service, account.0).unwrap().resets = resets.to_vec();
        }
    }
}

/// What one run of the binary did.
#[derive(Debug)]
pub struct Run {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    pub fn succeeded(&self) -> bool {
        self.code == Some(0)
    }
}

impl From<Output> for Run {
    fn from(output: Output) -> Self {
        Self {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}

/// The throwaway machine. Dropping it stops its daemon.
pub struct Machine {
    dir: TempDir,
    pub services: Services,
}

impl Machine {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let machine = Self {
            dir,
            services: Services::start(),
        };
        for folder in [machine.home(), machine.hotswap_home(), machine.bin(), machine.tmp()] {
            fs::create_dir_all(folder).unwrap();
        }
        machine.write_settings();
        machine.write_fakes();
        Self::link_binary(&machine.install_folder());
        machine
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    pub fn home(&self) -> PathBuf {
        self.root().join("home")
    }

    pub fn hotswap_home(&self) -> PathBuf {
        self.root().join("hs")
    }

    pub fn socket(&self) -> PathBuf {
        self.hotswap_home().join("hotswap.sock")
    }

    pub fn codex_home(&self) -> PathBuf {
        self.home().join(".codex")
    }

    /// Where the apps keep their logins on this machine.
    pub fn app_homes(&self) -> AppHomes {
        AppHomes {
            home: self.home(),
            hotswap_home: self.hotswap_home(),
            codex_home: self.codex_home(),
            user: "tester".into(),
        }
    }

    /// Where the install script puts hotswap, inside the temporary home, which is on `PATH`. Every command
    /// runs hotswap from there, through a link to the binary under test.
    pub fn install_folder(&self) -> PathBuf {
        self.home().join(".local/bin")
    }

    /// The hotswap every command runs.
    pub fn hotswap(&self) -> PathBuf {
        self.install_folder().join("hotswap")
    }

    /// Puts a link to the binary under test in `folder`, as a package manager links its copy into a folder
    /// on `PATH`, and returns the link.
    pub fn link_binary(folder: &Path) -> PathBuf {
        let link = folder.join("hotswap");
        fs::create_dir_all(folder).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_hotswap"), &link).unwrap();
        link
    }

    /// Puts the binary under test itself at `path`, as an installer copies it there: a hard link where the
    /// file system allows one, which costs no space, else a copy.
    pub fn place_binary(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let _ = fs::remove_file(path);
        let binary = env!("CARGO_BIN_EXE_hotswap");
        if fs::hard_link(binary, path).is_err() {
            fs::copy(binary, path).unwrap();
        }
    }

    pub fn claude_settings_path(&self) -> PathBuf {
        self.home().join(".claude/settings.json")
    }

    pub fn codex_hooks_path(&self) -> PathBuf {
        self.codex_home().join("hooks.json")
    }

    /// Records in Codex's `config.toml` that the user approved hotswap's hook.
    pub fn approve_codex_hook(&self) {
        let approval = format!(
            "[hooks.state.\"{}:stop:0:0\"]\ntrusted_hash = \"x\"\n",
            self.codex_hooks_path().display()
        );
        fs::create_dir_all(self.codex_home()).unwrap();
        fs::write(self.codex_home().join("config.toml"), approval).unwrap();
    }

    /// The folder on `PATH` with the fake `claude` and `codex`.
    pub fn bin(&self) -> PathBuf {
        self.root().join("bin")
    }

    pub fn tmp(&self) -> PathBuf {
        self.root().join("tmp")
    }

    /// Where the fake `claude` and `codex` find the login they sign in to.
    pub fn sign_in_folder(&self) -> PathBuf {
        self.root().join("sign-in")
    }

    /// Where the settings point the apps. Nothing is there unless a test puts it there.
    fn apps(&self) -> PathBuf {
        self.root().join("no-apps")
    }

    /// Where the settings say the Claude desktop app is.
    pub fn desktop_app(&self) -> PathBuf {
        desktop_stand_in(&self.apps())
    }

    /// Puts an empty bundle where the settings say the desktop app is, so it counts as installed. No
    /// process runs from it, so it is never running and nothing quits it, and opening it fails.
    pub fn install_desktop_app(&self) {
        fs::create_dir_all(self.desktop_app()).unwrap();
    }

    /// Takes away the fake `codex`, which is both on `PATH` and where the settings say, so Codex counts
    /// as not installed.
    pub fn uninstall_codex(&self) {
        fs::remove_file(self.bin().join("codex")).unwrap();
    }

    /// The command for `hotswap` on a Linux system without systemd, as most containers are: the fake
    /// `systemctl` is gone, and `PATH` holds only the folder of fakes.
    #[cfg(target_os = "linux")]
    pub fn command_without_systemd(&self, args: &str) -> Command {
        let _ = fs::remove_file(self.bin().join("systemctl"));
        let mut command = self.command(args);
        command.env("PATH", self.bin());
        command
    }

    /// Takes away the fake `claude`, the only one on `PATH`, so there is no `claude` command to run.
    pub fn uninstall_claude(&self) {
        fs::remove_file(self.bin().join("claude")).unwrap();
    }

    fn write_settings(&self) {
        let settings = guarded_settings(&self.apps(), &self.bin().join("codex"), &self.services.url);
        fs::write(self.hotswap_home().join("settings.json"), settings.to_string()).unwrap();
    }

    fn write_fakes(&self) {
        let claude = r#"#!/bin/sh
# Plays `claude auth login`: signs in to the login waiting in $FAKE_SIGN_IN. Its tokens go to
# $FAKE_CREDENTIALS, where Claude Code keeps them on this OS.
set -e
[ "$1" = "--version" ] && { echo "2.1.0 (Claude Code)"; exit 0; }
[ "$1 $2" = "auth login" ] || exit 64
mkdir -p "$(dirname "$FAKE_CREDENTIALS")"
cp "$FAKE_SIGN_IN/.credentials.json" "$FAKE_CREDENTIALS"
cp "$FAKE_SIGN_IN/.claude.json" "$HOME/.claude.json"
"#;
        let codex = r#"#!/bin/sh
# Plays `codex`: `login` writes the login waiting in $FAKE_SIGN_IN, or plays a person pressing Ctrl-C,
# which reaches the command that runs it too; the daemon commands do nothing.
set -e
case "$1" in
login)
    if [ -e "$FAKE_SIGN_IN/press-ctrl-c" ]; then
        kill -INT "$PPID"
        exit 130
    fi
    grep -qx 'cli_auth_credentials_store = "file"' "$CODEX_HOME/config.toml" || exit 65
    [ "$(ls -A "$CODEX_HOME")" = "config.toml" ] || exit 66
    cp "$FAKE_SIGN_IN/auth.json" "$CODEX_HOME/auth.json"
    echo "$CODEX_HOME" > "$FAKE_SIGN_IN/codex-home"
    ;;
app-server) ;;
--version) echo "codex-cli 0.50.0" ;;
*) exit 64 ;;
esac
"#;
        // Found before any real one, so no test reaches the real service manager, and every test sees a
        // system with systemd whatever runs it. No test installs the service, so it is never run.
        let systemctl = "#!/bin/sh\nexit 1\n";
        for (name, script) in [("claude", claude), ("codex", codex), ("systemctl", systemctl)] {
            let path = self.bin().join(name);
            fs::write(&path, script).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// Runs `hotswap` with these arguments, split on spaces.
    pub fn run(&self, args: &str) -> Run {
        self.command(args).output().unwrap().into()
    }

    /// The command for `hotswap` with these arguments, in this machine's environment only.
    pub fn command(&self, args: &str) -> Command {
        let mut command = self.program(self.hotswap());
        command.args(args.split_whitespace());
        command
    }

    /// Runs `hotswap` by its name, as a person types it, with `folder` first on `PATH` and the install
    /// folder left off it.
    pub fn run_by_name(&self, folder: &Path, args: &str) -> Run {
        let path = std::env::join_paths([folder, &self.bin(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
        self.program("hotswap")
            .env("PATH", path)
            .args(args.split_whitespace())
            .output()
            .unwrap()
            .into()
    }

    /// The command for any program, in this machine's environment only, as a host on it would run one.
    pub fn program(&self, program: impl AsRef<OsStr>) -> Command {
        let (home, hotswap_home) = (self.home(), self.hotswap_home());
        // Every run is confined to the temporary folder; this guards the guard.
        assert!(home.starts_with(self.root()) && hotswap_home.starts_with(self.root()));
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("HOME", &home)
            .env("HOTSWAP_HOME", &hotswap_home)
            .env("CODEX_HOME", self.codex_home())
            .env("TMPDIR", self.tmp())
            .env("USER", "tester")
            .env(
                "PATH",
                format!(
                    "{}:{}:/usr/bin:/bin",
                    self.install_folder().display(),
                    self.bin().display()
                ),
            )
            .env("FAKE_SIGN_IN", self.sign_in_folder())
            .env("FAKE_CREDENTIALS", self.app_homes().claude_credentials());
        command
    }

    /// Sets one debug setting. The daemon reads the settings when it starts.
    pub fn set_debug(&self, key: &str, value: Value) {
        let path = self.hotswap_home().join("settings.json");
        let mut settings: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        settings["debug"][key] = value;
        fs::write(path, settings.to_string()).unwrap();
    }

    /// Runs the hook client as an app does: `input` on standard input, and the session's own environment
    /// variables besides this machine's.
    pub fn hook(&self, args: &str, input: &Value, env: &[(&str, &str)]) -> Run {
        let mut child = self
            .command(&format!("hook {args}"))
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        child.wait_with_output().unwrap().into()
    }

    /// Waits up to five seconds for a log line that contains `text`. The daemon may log after answering.
    pub fn log_shows(&self, text: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.log().contains(text) {
            if Instant::now() > deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
        true
    }

    /// Makes `account` Claude Code's active login, as `claude` would on signing in.
    pub fn claude_code_signs_in(&self, account: Account) {
        self.services.set_usage(account, 0.0, 0.0);
        self.app_homes()
            .claude_code_signs_in(account.0, &account.email())
            .unwrap();
    }

    /// The desktop app signs in to `account` by itself. Returns the `oauth:` entries it wrote.
    pub fn claude_desktop_signs_in(&self, account: Account) -> serde_json::Map<String, Value> {
        self.services.set_usage(account, 0.0, 0.0);
        self.app_homes().claude_desktop_signs_in(account.0).unwrap()
    }

    /// Readies the login that the fake `claude auth login` will sign in to.
    pub fn claude_login_waits_for(&self, account: Account) {
        self.services.set_usage(account, 0.0, 0.0);
        let folder = self.sign_in_folder();
        fs::create_dir_all(&folder).unwrap();
        let credentials = logins::claude_credentials(account.0);
        fs::write(folder.join(".credentials.json"), credentials.to_string()).unwrap();
        let claude_json = json!({"oauthAccount": logins::claude_account(account.0, &account.email())});
        fs::write(folder.join(".claude.json"), claude_json.to_string()).unwrap();
    }

    /// Readies the login that the fake `codex login` will sign in to.
    pub fn codex_login_waits_for(&self, account: Account) {
        self.services.set_usage(account, 0.0, 0.0);
        let folder = self.sign_in_folder();
        fs::create_dir_all(&folder).unwrap();
        let auth = logins::codex_auth(account.0, &account.email());
        fs::write(folder.join("auth.json"), auth.to_string()).unwrap();
    }

    /// The account Claude Code's active login belongs to, by its access token.
    pub fn claude_code_active(&self) -> Option<String> {
        self.app_homes().claude_code_active()
    }

    /// The account Codex's active login belongs to.
    pub fn codex_active(&self) -> Option<String> {
        self.app_homes().codex_active()
    }

    pub fn log(&self) -> String {
        fs::read_to_string(self.hotswap_home().join("hotswap.log")).unwrap_or_default()
    }

    /// How many times a daemon started here.
    pub fn daemon_starts(&self) -> usize {
        self.log().matches("daemon: started").count()
    }

    /// The pid of the daemon that started last, from its log line.
    pub fn daemon_pid(&self) -> u32 {
        let log = self.log();
        let line = log.lines().rev().find(|line| line.contains("daemon: started")).unwrap();
        line.rsplit("pid ")
            .next()
            .unwrap()
            .trim_end_matches(')')
            .parse()
            .unwrap()
    }

    /// Waits for the daemon to remove its socket, as it does when it stops.
    pub fn wait_for_daemon_to_stop(&self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.socket().exists() {
            if Instant::now() > deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
        true
    }

    /// Asks the daemon to stop, speaking the API directly. Returns whether it answered.
    pub fn shut_down_daemon(&self) -> bool {
        ask_daemon_to_stop(&self.socket(), Duration::from_secs(2)) && self.wait_for_daemon_to_stop()
    }

    /// Connects to the daemon's socket and returns the daemon's hello.
    pub fn connect(&self) -> (UnixStream, DaemonMessage) {
        let mut stream = UnixStream::connect(self.socket()).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let hello = read_frame(&mut stream).unwrap();
        (stream, hello)
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.shut_down_daemon();
    }
}

/// A JSON file, or `null` when it doesn't exist.
pub fn read_json(path: &Path) -> Value {
    fs::read_to_string(path).map_or(Value::Null, |text| serde_json::from_str(&text).unwrap())
}

pub fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

pub fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// What Claude Code passes a hook on standard input.
pub fn hook_input(session: &str) -> Value {
    json!({
        "session_id": session,
        "transcript_path": format!("/nowhere/{session}.jsonl"),
        "cwd": "/src",
        "hook_event_name": "Stop",
    })
}
