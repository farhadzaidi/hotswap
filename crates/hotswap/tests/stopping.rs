//! Stopping the real daemon with a signal when it was started by an application rather than a terminal:
//! detached, with no terminal and its output going nowhere, sometimes outliving the process that started
//! it. Whatever its clients are doing, even with a request waiting on a login read that never returns, a
//! stop ends within the limit, tells subscribers, logs it, and leaves no socket or lock behind.
#![cfg(unix)]
// The helpers' steps fail their test when they fail.
#![allow(clippy::unwrap_used)]

mod support;

use std::fs::{self, File};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hotswap_core::stop::LIMIT;
use hotswap_protocol::error::ErrorCode;
use hotswap_protocol::event::Event;
use hotswap_protocol::frame::{encode, read_frame};
use hotswap_protocol::hello::{API_VERSION, ClientHello, ClientInfo};
use hotswap_protocol::reply::{DaemonMessage, Outcome};
use serde_json::{Value, json};
use support::Machine;

/// A daemon started the way an application starts one.
struct Detached {
    pid: u32,
    /// The child, when the process that started the daemon is still its parent.
    child: Option<Child>,
}

impl Detached {
    /// Started as this test's own child, in its own process group, with no terminal and no output.
    fn child_of_this_process(machine: &Machine) -> Self {
        let child = machine
            .command("daemon")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let daemon = Self {
            pid: child.id(),
            child: Some(child),
        };
        daemon.wait_until_started(machine);
        daemon
    }

    /// Started by a parent that exits at once, so the daemon is re-parented as an application's is when the
    /// application quits first.
    fn orphaned(machine: &Machine) -> Self {
        let launched = machine
            .program("/bin/sh")
            .args([
                "-c",
                "\"$0\" daemon </dev/null >/dev/null 2>&1 & echo $!",
                env!("CARGO_BIN_EXE_hotswap"),
            ])
            .output()
            .unwrap();
        let pid = String::from_utf8(launched.stdout).unwrap().trim().parse().unwrap();
        let daemon = Self { pid, child: None };
        daemon.wait_until_started(machine);
        daemon
    }

    fn wait_until_started(&self, machine: &Machine) {
        assert!(
            machine.log_shows(&format!("daemon: started (pid {})", self.pid)),
            "{}",
            machine.log()
        );
    }

    fn signal(&self, name: &str) {
        let sent = Command::new("kill")
            .args([&format!("-{name}"), &self.pid.to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
    }

    fn is_running(&mut self) -> bool {
        if let Some(child) = &mut self.child {
            return child.try_wait().unwrap().is_none();
        }
        // A zombie has exited; its new parent reaps it in its own time.
        let state = Command::new("ps")
            .args(["-o", "stat=", "-p", &self.pid.to_string()])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&state.stdout);
        !state.trim().is_empty() && !state.trim_start().starts_with('Z')
    }

    /// Sends the signal and returns how long the daemon took to exit, or `None` when it was still running
    /// a while past the limit; it is then killed, so no test leaves it behind.
    fn stop_with(&mut self, signal: &str) -> Option<Duration> {
        let sent = Instant::now();
        self.signal(signal);
        let give_up = LIMIT.unsigned_abs() + Duration::from_secs(3);
        while sent.elapsed() < give_up {
            if !self.is_running() {
                return Some(sent.elapsed());
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.signal("KILL");
        None
    }
}

/// A client on its own connection. A thread reads every message the daemon sends it until the connection
/// closes.
struct Client {
    stream: UnixStream,
    messages: Arc<Mutex<Vec<DaemonMessage>>>,
    reader: thread::JoinHandle<()>,
}

impl Client {
    fn send(machine: &Machine, request: &Value) -> Self {
        let (stream, _) = machine.connect();
        let reader_stream = stream.try_clone().unwrap();
        Self::write_request(&stream, request);
        let messages: Arc<Mutex<Vec<DaemonMessage>>> = Arc::default();
        let read = Arc::clone(&messages);
        let reader = thread::spawn(move || {
            let mut stream = reader_stream;
            stream.set_read_timeout(None).unwrap();
            while let Ok(message) = read_frame::<_, DaemonMessage>(&mut stream) {
                read.lock().unwrap().push(message);
            }
        });
        Self {
            stream,
            messages,
            reader,
        }
    }

    /// Sends a request and never reads anything back.
    fn never_reading(machine: &Machine, request: &Value) -> UnixStream {
        let stream = UnixStream::connect(machine.socket()).unwrap();
        Self::write_request(&stream, request);
        stream
    }

    fn write_request(mut stream: &UnixStream, request: &Value) {
        let hello = ClientHello {
            api_version: API_VERSION,
            client: ClientInfo {
                name: String::from("test"),
                version: String::from("1"),
            },
        };
        let mut bytes = encode(&hello).unwrap();
        bytes.extend(encode(request).unwrap());
        stream.write_all(&bytes).unwrap();
    }

    /// Waits up to five seconds for a message that `wanted` accepts.
    fn waits_for(&self, wanted: impl Fn(&DaemonMessage) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.messages.lock().unwrap().iter().any(&wanted) {
            if Instant::now() > deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
        true
    }

    /// Every message the daemon sent, once it has closed the connection.
    fn all(self) -> Vec<DaemonMessage> {
        self.reader.join().unwrap();
        drop(self.stream);
        Arc::try_unwrap(self.messages).unwrap().into_inner().unwrap()
    }
}

fn subscribe() -> Value {
    json!({"type": "events.subscribe", "apps": null, "environment": null})
}

fn list() -> Value {
    json!({"type": "accounts.list", "apps": null, "refresh": false, "environment": null})
}

fn subscribed(message: &DaemonMessage) -> bool {
    matches!(
        message,
        DaemonMessage::Result {
            result: Outcome::Subscribed { .. }
        }
    )
}

fn told_stopping(messages: &[DaemonMessage]) -> bool {
    matches!(messages.last(), Some(DaemonMessage::Event(envelope)) if envelope.event == Event::DaemonStopping)
}

/// Makes Claude Code's login a pipe with no writer, so reading it never returns, as a password-store read
/// does while a prompt nobody sees waits for an answer.
fn stall_claude_code_login(machine: &Machine) {
    let credentials = machine.app_homes().claude_credentials();
    fs::create_dir_all(credentials.parent().unwrap()).unwrap();
    let made = Command::new("mkfifo").arg(&credentials).status().unwrap();
    assert!(made.success());
}

/// Whether a new process could take the daemon's lock now.
fn lock_is_free(machine: &Machine) -> bool {
    match File::open(machine.hotswap_home().join("hotswap.lock")) {
        Ok(file) => file.try_lock().is_ok(),
        Err(_) => true,
    }
}

/// The stop's limit, with room for a loaded machine.
fn within_the_limit(took: Option<Duration>) -> bool {
    took.is_some_and(|took| took < LIMIT.unsigned_abs() + Duration::from_secs(1))
}

/// A subscriber and a request stuck on a login read, then the signal.
fn stop_while_stuck(machine: &Machine, mut daemon: Detached, signal: &str) {
    let subscriber = Client::send(machine, &subscribe());
    assert!(subscriber.waits_for(subscribed));
    stall_claude_code_login(machine);
    let stuck = Client::send(machine, &list());
    // The list has reached the login read and waits there.
    thread::sleep(Duration::from_millis(300));

    let took = daemon.stop_with(signal);

    assert!(within_the_limit(took), "took {took:?}; log:\n{}", machine.log());
    assert!(told_stopping(&subscriber.all()));
    let stuck = stuck.all();
    assert!(
        matches!(stuck.last(), Some(DaemonMessage::Error { error }) if error.code == ErrorCode::ShuttingDown),
        "{stuck:?}"
    );
    let log = machine.log();
    assert!(
        log.contains(&format!("daemon: received SIG{signal}; stopping")),
        "{log}"
    );
    assert!(log.contains("stopping without finishing accounts.list"), "{log}");
    assert!(log.contains("daemon: stopped"), "{log}");
    assert!(!machine.socket().exists());
    assert!(lock_is_free(machine));

    // The next start is clean.
    fs::remove_file(machine.app_homes().claude_credentials()).unwrap();
    let run = machine.run("list");
    assert!(run.succeeded(), "{run:?}");
    assert_eq!(machine.daemon_starts(), 2);
}

#[test]
fn sigterm_stops_a_detached_daemon_while_a_request_waits_on_a_login_read_that_never_returns() {
    let machine = Machine::new();
    let daemon = Detached::child_of_this_process(&machine);
    stop_while_stuck(&machine, daemon, "TERM");
}

#[test]
fn sigint_stops_an_orphaned_daemon_while_a_request_waits_on_a_login_read_that_never_returns() {
    let machine = Machine::new();
    let daemon = Detached::orphaned(&machine);
    stop_while_stuck(&machine, daemon, "INT");
}

#[test]
fn sigterm_stops_a_busy_orphaned_daemon_and_ends_what_each_client_has_open() {
    let machine = Machine::new();
    let mut daemon = Detached::orphaned(&machine);
    let subscriber = Client::send(&machine, &subscribe());
    assert!(subscriber.waits_for(subscribed));
    let _never_reads = Client::never_reading(&machine, &subscribe());
    let hold = Client::send(
        &machine,
        &json!({"type": "session.hold", "app": "codex", "session": {"id": "host-thread"}}),
    );
    assert!(hold.waits_for(|message| matches!(message, DaemonMessage::Result { .. })));
    let sign_in = Client::send(&machine, &json!({"type": "sign_in.begin", "app": "codex"}));
    assert!(sign_in.waits_for(|message| matches!(message, DaemonMessage::Result { .. })));
    assert!(
        machine
            .hotswap_home()
            .join("sign-in")
            .read_dir()
            .unwrap()
            .next()
            .is_some()
    );
    // A client that connected and went away.
    drop(UnixStream::connect(machine.socket()).unwrap());

    let took = daemon.stop_with("TERM");

    assert!(within_the_limit(took), "took {took:?}; log:\n{}", machine.log());
    assert!(told_stopping(&subscriber.all()));
    let hold = hold.all();
    assert!(
        matches!(
            hold.last(),
            Some(DaemonMessage::Result {
                result: Outcome::SessionHeld { .. }
            })
        ),
        "the hold's connection closes with nothing more: {hold:?}"
    );
    sign_in.all();
    assert!(!machine.hotswap_home().join("sign-in").exists());
    let log = machine.log();
    assert!(log.contains("daemon: received SIGTERM; stopping"), "{log}");
    assert!(!log.contains("without finishing"), "{log}");
    assert!(log.contains("daemon: stopped"), "{log}");
    assert!(!machine.socket().exists());
    assert!(lock_is_free(&machine));
}

#[test]
fn sigterm_before_any_request_stops_the_daemon_at_once() {
    let machine = Machine::new();
    let mut daemon = Detached::orphaned(&machine);

    let took = daemon.stop_with("TERM");

    assert!(took.is_some_and(|took| took < Duration::from_secs(2)), "took {took:?}");
    assert!(machine.log().contains("daemon: stopped"));
    assert!(!machine.socket().exists());
}

#[test]
fn sighup_is_logged_and_the_daemon_keeps_serving() {
    let machine = Machine::new();
    let mut daemon = Detached::child_of_this_process(&machine);

    daemon.signal("HUP");

    assert!(machine.log_shows("daemon: received SIGHUP; it keeps running"));
    assert!(daemon.is_running());
    let run = machine.run("list");
    assert!(run.succeeded(), "{run:?}");
    assert_eq!(machine.daemon_starts(), 1);
    assert!(daemon.stop_with("TERM").is_some());
}
