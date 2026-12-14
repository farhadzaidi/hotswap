//! The real binary on Windows, in a throwaway machine: the daemon on a named pipe of its own, commands and
//! the hook client reaching it, switching a login, and `install`'s hooks. Every run gets its own profile
//! folders and fake services, and passes `--no-service` or needs no service, so nothing reaches the real
//! user's files or Task Scheduler. The tests in `shared` run here and in `daemon.rs` alike.
#![cfg(windows)]
// The machine's setup steps fail their test when they fail.
#![allow(clippy::unwrap_used)]

mod shared;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hotswap_adapters::Folders;
use hotswap_adapters::pipe;
use hotswap_core::stop::LIMIT;
use hotswap_protocol::event::Event;
use hotswap_protocol::frame::{read_frame, write_frame};
use hotswap_protocol::hello::API_VERSION;
use hotswap_protocol::reply::{DaemonMessage, Outcome};
use hotswap_sandbox::guards::guarded_settings;
use hotswap_sandbox::logins::AppHomes;
use hotswap_sandbox::services::{AccountSource, FakeAccounts, FakeServices};
use jiff::Timestamp;
use serde_json::{Value, json};
use tempfile::TempDir;

const USER: &str = "tester";

struct Machine {
    dir: TempDir,
    accounts: Arc<Mutex<FakeAccounts>>,
    services: FakeServices,
}

impl Machine {
    fn new() -> Self {
        let accounts = Arc::default();
        let services = FakeServices::start(AccountSource::Memory(Arc::clone(&accounts))).unwrap();
        let machine = Self {
            dir: tempfile::tempdir().unwrap(),
            accounts,
            services,
        };
        for folder in [
            machine.home(),
            machine.hotswap_home(),
            machine.root().join("tmp"),
            machine.bin(),
        ] {
            fs::create_dir_all(folder).unwrap();
        }
        // Claude Code counts as installed only with a `claude` on `PATH`. Nothing here runs it, so an empty
        // file is enough to be found.
        fs::write(machine.bin().join("claude.exe"), b"").unwrap();
        let nowhere = machine.root().join("no-apps");
        let settings = guarded_settings(&nowhere, &nowhere.join("codex.exe"), &machine.services.url);
        fs::write(machine.hotswap_home().join("settings.json"), settings.to_string()).unwrap();
        machine
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn home(&self) -> PathBuf {
        self.root().join("home")
    }

    fn hotswap_home(&self) -> PathBuf {
        self.root().join("hs")
    }

    /// The only folder on `PATH`.
    fn bin(&self) -> PathBuf {
        self.root().join("bin")
    }

    fn app_homes(&self) -> AppHomes {
        AppHomes {
            home: self.home(),
            hotswap_home: self.hotswap_home(),
            codex_home: self.home().join(".codex"),
            user: USER.into(),
        }
    }

    /// The daemon's pipe, as the binary names it for this machine's user and home.
    fn pipe(&self) -> String {
        let tag = Folders::moved_to(self.hotswap_home()).home_tag().unwrap();
        format!(r"\\.\pipe\hotswap-{USER}-{tag}")
    }

    /// The binary under test, where cargo puts it: beside the folder of this test program, wherever both
    /// were copied.
    fn binary() -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        exe.parent().unwrap().parent().unwrap().join("hotswap.exe")
    }

    /// `hotswap` with these arguments, split on spaces, in this machine's environment only.
    fn command(&self, args: &str) -> Command {
        let home = self.home();
        let mut command = Command::new(Self::binary());
        command
            .args(args.split_whitespace())
            .env_clear()
            .env("USERPROFILE", &home)
            .env("USERNAME", USER)
            .env("APPDATA", home.join(r"AppData\Roaming"))
            .env("LOCALAPPDATA", home.join(r"AppData\Local"))
            .env("HOTSWAP_HOME", self.hotswap_home())
            .env("CODEX_HOME", home.join(".codex"))
            .env("TEMP", self.root().join("tmp"))
            .env("TMP", self.root().join("tmp"))
            .env("PATH", self.bin())
            // Windows sockets need it, even for the local fake services.
            .env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
        command
    }

    fn run(&self, args: &str) -> Output {
        self.command(args).output().unwrap()
    }

    fn hook(&self, args: &str, input: &Value) -> Output {
        let mut child = self
            .command(&format!("hook {args}"))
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
        child.wait_with_output().unwrap()
    }

    fn signs_in(&self, handle: &str) {
        self.accounts
            .lock()
            .unwrap()
            .set_usage(handle, 0.0, 0.0, Timestamp::now());
        self.app_homes()
            .claude_code_signs_in(handle, &format!("{handle}@example.com"))
            .unwrap();
    }

    fn log(&self) -> String {
        fs::read_to_string(self.hotswap_home().join("hotswap.log")).unwrap_or_default()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        // The service was never installed here, so this only stops the daemon.
        let _ = self.run("uninstall");
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn a_command_starts_the_daemon_on_its_own_pipe_and_uninstall_stops_it() {
    let machine = Machine::new();
    assert!(pipe::connect(&machine.pipe()).unwrap().is_none());

    let list = machine.run("list");

    assert!(list.status.success(), "{list:?}");
    assert!(machine.log().contains("daemon: started"), "{}", machine.log());
    assert!(pipe::connect(&machine.pipe()).unwrap().is_some());
    let uninstall = machine.run("uninstall");
    assert!(stdout(&uninstall).contains("stopped the daemon"), "{uninstall:?}");
    assert!(pipe::connect(&machine.pipe()).unwrap().is_none());
}

#[test]
fn api_endpoint_names_the_pipe_and_checks_its_owner_once_a_daemon_answers() {
    let machine = Machine::new();
    let endpoint = |args: &str| -> Value { serde_json::from_slice(&machine.run(args).stdout).unwrap() };
    let pipe = json!({"type": "pipe", "name": machine.pipe()});

    assert_eq!(
        endpoint("api endpoint"),
        json!({"endpoint": pipe, "running": false, "owner_checked": false, "service": "not_installed"})
    );
    assert_eq!(
        endpoint("api endpoint --start"),
        json!({"endpoint": pipe, "running": true, "owner_checked": true, "service": "not_installed"})
    );
}

#[test]
fn a_second_home_has_a_daemon_of_its_own() {
    let (first, second) = (Machine::new(), Machine::new());
    assert!(first.run("list").status.success());
    assert!(second.run("list").status.success());
    assert_ne!(first.pipe(), second.pipe());
    assert!(second.log().contains("daemon: started"));
    assert_eq!(first.log().matches("daemon: started").count(), 1);
}

#[test]
fn use_switches_claude_codes_credentials_file() {
    let machine = Machine::new();
    machine.signs_in("work");
    assert!(machine.run("list").status.success());
    machine.signs_in("personal");
    assert!(machine.run("list").status.success());
    assert_eq!(machine.app_homes().claude_code_active().as_deref(), Some("personal"));

    let switched = machine.run("claude-code use work");

    assert_eq!(
        stdout(&switched),
        "claude-code: switched to work (work@example.com · 5h 0%, 7d 0%)\n",
        "{switched:?}"
    );
    assert_eq!(machine.app_homes().claude_code_active().as_deref(), Some("work"));
    assert!(machine.home().join(r".claude\.credentials.json").is_file());
}

#[test]
fn the_hook_client_answers_quietly_with_or_without_a_daemon() {
    let machine = Machine::new();
    let input = json!({"session_id": "s1", "transcript_path": r"C:\nowhere\s1.jsonl", "cwd": r"C:\src"});

    let alone = machine.hook("claude-code stop", &input);
    assert!(machine.run("list").status.success());
    let answered = machine.hook("claude-code stop", &input);

    for output in [alone, answered] {
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stdout.is_empty() && output.stderr.is_empty(), "{output:?}");
    }
}

#[test]
fn install_writes_hooks_that_run_the_program_it_ran_as_without_shell_quoting_trouble() {
    let machine = Machine::new();

    let install = machine.run("install --no-service");

    assert!(install.status.success(), "{install:?}");
    let program = Machine::binary();
    let read = |path: PathBuf| -> Value { serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap() };
    let claude = read(machine.home().join(r".claude\settings.json"));
    assert_eq!(
        claude["hooks"]["Stop"][0]["hooks"][0],
        json!({
            "type": "command",
            "command": program,
            "args": ["hook", "claude-code", "stop"],
            "asyncRewake": true,
            "timeout": 21600,
        })
    );
    let codex = read(machine.home().join(r".codex\hooks.json"));
    assert_eq!(
        codex["hooks"]["Stop"][0]["hooks"][0]["command"],
        format!("& '{}' hook codex stop", program.display())
    );
}

#[test]
fn install_run_from_cmd_by_bare_name_names_the_program_as_its_file_is_spelled() {
    let machine = Machine::new();
    let program = machine.bin().join("hotswap.exe");
    fs::copy(Machine::binary(), &program).unwrap();
    let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    let mut command = Command::new(cmd);
    command.env_clear();
    for (name, value) in machine.command("").get_envs() {
        if let Some(value) = value {
            command.env(name, value);
        }
    }
    // cmd.exe finds a bare name through PATHEXT and starts it by PATHEXT's spelling, `hotswap.EXE`. It looks
    // in its working folder first, so that holds no hotswap.
    let install = command
        .current_dir(machine.root())
        .env("PATHEXT", ".COM;.EXE;.BAT;.CMD")
        .args(["/d", "/c", "hotswap install --no-service"])
        .output()
        .unwrap();

    assert!(install.status.success(), "{install:?}");
    let claude: Value =
        serde_json::from_str(&fs::read_to_string(machine.home().join(r".claude\settings.json")).unwrap()).unwrap();
    assert_eq!(
        claude["hooks"]["Stop"][0]["hooks"][0]["command"],
        json!(program.display().to_string())
    );
}

/// Sends a hello and a request on a new connection to the daemon, and reads the daemon's hello.
fn send(machine: &Machine, request: &Value) -> fs::File {
    let mut pipe = pipe::connect(&machine.pipe()).unwrap().unwrap();
    let hello = json!({"type": "hello", "api_version": API_VERSION, "client": {"name": "test", "version": "1"}});
    write_frame(&mut pipe, &hello).unwrap();
    write_frame(&mut pipe, request).unwrap();
    let _: DaemonMessage = read_frame(&mut pipe).unwrap();
    pipe
}

// A daemon started in the background has no console, so no console event reaches it: a client's
// `daemon.shutdown` is how it stops, and gets the same limit a signal gets on the other systems.
#[test]
fn a_shutdown_request_stops_a_daemon_with_a_subscriber_and_a_hold_within_the_limit() {
    let machine = Machine::new();
    assert!(machine.run("list").status.success());
    let mut subscriber = send(
        &machine,
        &json!({"type": "events.subscribe", "apps": null, "environment": null}),
    );
    let answer: DaemonMessage = read_frame(&mut subscriber).unwrap();
    assert!(
        matches!(
            answer,
            DaemonMessage::Result {
                result: Outcome::Subscribed { .. }
            }
        ),
        "{answer:?}"
    );
    let mut hold = send(
        &machine,
        &json!({"type": "session.hold", "app": "codex", "session": {"id": "host-thread"}}),
    );
    let answer: DaemonMessage = read_frame(&mut hold).unwrap();
    assert!(matches!(answer, DaemonMessage::Result { .. }), "{answer:?}");

    let since = Instant::now();
    let mut stop = send(&machine, &json!({"type": "daemon.shutdown"}));
    let answer: DaemonMessage = read_frame(&mut stop).unwrap();
    assert!(
        matches!(
            answer,
            DaemonMessage::Result {
                result: Outcome::ShuttingDown
            }
        ),
        "{answer:?}"
    );
    // Events from before the stop may come first; the connection closes after the last one.
    let mut last = None;
    while let Ok(message) = read_frame::<_, DaemonMessage>(&mut subscriber) {
        last = Some(message);
    }
    assert!(
        matches!(&last, Some(DaemonMessage::Event(envelope)) if envelope.event == Event::DaemonStopping),
        "{last:?}"
    );
    while pipe::connect(&machine.pipe()).unwrap().is_some() {
        assert!(since.elapsed() < LIMIT.unsigned_abs(), "the daemon didn't stop");
        std::thread::sleep(Duration::from_millis(20));
    }

    assert!(machine.log().contains("daemon: stopped"), "{}", machine.log());
    // The next start is clean.
    assert!(machine.run("list").status.success());
    assert_eq!(machine.log().matches("daemon: started").count(), 2);
}
