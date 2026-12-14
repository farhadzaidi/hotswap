//! The example Node.js client, `docs/examples/node/hotswap.mjs`, run by Node against a live sandbox's
//! daemon as a host would run it: it finds the daemon through the sandbox's `hotswap`, lists the accounts,
//! follows a switch as events, holds a session, gets a verdict for a session that hit a limit, and reports
//! a refusal's code. Against a stand-in for an older daemon, it sends no reset whose `kind` that daemon
//! would ignore. Where Node.js isn't on `PATH`, the tests say so and pass.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::{Teardown, assert_nothing_left, build_hotswap, sandbox, sandbox_root};
use serde_json::{Value, json};

/// How long the example gets to print what a step expects. Generous, because it only runs out when the
/// step fails.
const WAIT: Duration = Duration::from_secs(30);

#[test]
fn the_node_example_lists_follows_a_switch_holds_a_session_gets_a_verdict_and_reports_a_refusal() {
    let Some(node) = node_on_path() else {
        eprintln!("skipped: node isn't on PATH, so the example Node.js client can't run");
        return;
    };
    build_hotswap();
    let root = sandbox_root("node");
    let teardown = Teardown(root.clone());
    let example = Example { root: &root, node };
    run(sandbox(&root).arg("up"));
    for args in [
        ["account", "add", "anthropic", "work"],
        ["account", "add", "anthropic", "personal"],
    ] {
        run(sandbox(&root).args(args));
    }

    // Claude Code signs in by itself; listing saves each app's new active login first.
    run(sandbox(&root).args(["signin", "claude-code", "work"]));
    example.run(&["list"]);
    run(sandbox(&root).args(["signin", "claude-code", "personal"]));
    let accounts: Value = serde_json::from_slice(&example.run(&["list"]).stdout).unwrap();
    let claude_code = app_entry(&accounts, "claude-code");
    assert_eq!(account_names(claude_code), ["work", "personal"], "{claude_code}");
    assert_eq!(claude_code["active"]["name"], "personal", "{claude_code}");

    let mut subscriber = example.subscribe("claude-code");
    let snapshot = subscriber.next_where("the snapshot", |line| line["type"] == "subscribed");
    let entry = app_entry(&snapshot["accounts"], "claude-code");
    assert_eq!(entry["active"]["name"], "personal", "{snapshot}");

    run(sandbox(&root).args(["hotswap", "claude-code", "use", "work"]));
    let switched = subscriber.next_where("the switch", |line| line["type"] == "switched");
    assert_eq!(switched["app"], "claude-code", "{switched}");
    assert_eq!(switched["from"]["name"], "personal", "{switched}");
    assert_eq!(switched["to"]["name"], "work", "{switched}");
    assert_eq!(switched["trigger"], "command", "{switched}");
    // Entries also change by time alone, so the one that shows the switch is looked for, not the next.
    subscriber.next_where("the entry after the switch", |line| {
        line["type"] == "app_changed" && line["entry"]["active"]["name"] == "work"
    });
    drop(subscriber);

    // A hold stays open after its result, which `request` couldn't do.
    let mut holder = example.hold("codex", "t1");
    let held = holder.next_where("the hold", |line| line["type"] == "session_held");
    assert_eq!(held["app"], "codex", "{held}");
    assert_eq!(held["session_id"], "t1", "{held}");
    drop(holder);

    let refused = example.output(&["request", "accounts.use", r#"{"app": "claude-code", "name": "nobody"}"#]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("no_such_account: "), "{stderr}");

    // A session on the active account fails at its limit while the account is out: hotswap switches,
    // and once running sessions have had time to catch up, the verdict says to continue.
    run(sandbox(&root).args(["usage", "work", "5h=100", "--reset", "60"]));
    let turn = r#"{"app": "claude-code", "session": {"id": "n1"}, "outcome": "usage_limit"}"#;
    let ended = example.run(&["request", "session.turn_ended", turn]);
    let verdict: Value = serde_json::from_slice(&ended.stdout).unwrap();
    assert_eq!(verdict["type"], "continue", "{verdict}");
    assert_eq!(verdict["account"]["name"], "personal", "{verdict}");
    assert_eq!(verdict["switched"], true, "{verdict}");
    assert_eq!(verdict["restart"], false, "{verdict}");
    let progress = String::from_utf8_lossy(&ended.stderr);
    assert!(progress.contains(r#"progress: {"type":"settling""#), "{progress}");

    drop(teardown);
    assert_nothing_left(&root);
}

#[test]
fn the_node_example_sends_no_reset_of_a_kind_to_a_daemon_that_would_ignore_the_kind() {
    let Some(node) = node_on_path() else {
        eprintln!("skipped: node isn't on PATH, so the example Node.js client can't run");
        return;
    };
    let root = sandbox_root("node-old");
    std::fs::create_dir_all(&root).unwrap();
    let socket = root.join("old.sock");
    // A daemon of an older build: it handles resets, but not the `kind` that names which one to spend.
    let listener = UnixListener::bind(&socket).unwrap();
    let old_daemon = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let hello = json!({
            "type": "hello",
            "api_version": 1,
            "daemon": {"version": "0.0.1", "run_id": "old"},
            "capabilities": ["accounts.list", "accounts.reset"],
        });
        write_message(&mut stream, &hello);
        // It answers nothing: the client's hello, then a request if one comes, and the connection closes.
        let mut received = Vec::new();
        while let Some(message) = read_message(&mut stream) {
            let request = message["type"] != "hello";
            received.push(message);
            if request {
                break;
            }
        }
        received
    });
    // Stands in for `hotswap api endpoint`, naming the old daemon's socket.
    let hotswap = root.join("hotswap");
    let endpoint = json!({"endpoint": {"type": "unix", "path": socket}, "owner_checked": true});
    std::fs::write(&hotswap, format!("#!/bin/sh\necho '{endpoint}'\n")).unwrap();
    std::fs::set_permissions(&hotswap, std::fs::Permissions::from_mode(0o755)).unwrap();

    let reset = r#"{"name": "work", "kind": "weekly"}"#;
    let refused = Command::new(node)
        .arg(example_script())
        .arg(&hotswap)
        .args(["request", "accounts.reset", reset])
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("accounts.reset.kind"), "{stderr}");
    let received = old_daemon.join().unwrap();
    let types: Vec<_> = received.iter().map(|message| &message["type"]).collect();
    assert_eq!(types, ["hello"], "{received:?}");
    std::fs::remove_dir_all(&root).unwrap();
}

/// Writes one API message: its length as 4 bytes, little-endian, then its JSON.
fn write_message(stream: &mut UnixStream, message: &Value) {
    let body = message.to_string();
    let length = u32::try_from(body.len()).unwrap();
    stream.write_all(&length.to_le_bytes()).unwrap();
    stream.write_all(body.as_bytes()).unwrap();
}

/// Reads one API message, or `None` once the connection ends.
fn read_message(stream: &mut UnixStream) -> Option<Value> {
    let mut length = [0; 4];
    stream.read_exact(&mut length).ok()?;
    let mut body = vec![0; usize::try_from(u32::from_le_bytes(length)).unwrap()];
    stream.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// The example client.
fn example_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/node/hotswap.mjs")
}

/// The `node` a host would find on `PATH`.
fn node_on_path() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|folder| folder.join("node"))
        .find(|path| path.is_file())
}

/// The example, run with Node inside the sandbox.
struct Example<'a> {
    root: &'a Path,
    node: PathBuf,
}

impl Example<'_> {
    fn command(&self, args: &[&str]) -> Command {
        let script = example_script();
        // The sandbox's guarded `hotswap`, by its path: the user's own may come first on the outer `PATH`.
        let hotswap = self.root.join("bin/hotswap");
        let mut command = sandbox(self.root);
        command.arg("exec").arg(&self.node).arg(script).arg(hotswap).args(args);
        command
    }

    fn output(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Runs the example, which must succeed.
    fn run(&self, args: &[&str]) -> Output {
        run(&mut self.command(args))
    }

    /// Starts `subscribe` in the background.
    fn subscribe(&self, app: &str) -> Background {
        self.background(&["subscribe", app])
    }

    /// Starts `hold` in the background.
    fn hold(&self, app: &str, session: &str) -> Background {
        self.background(&["hold", app, session])
    }

    /// Starts a command that runs until it is stopped, and collects what it prints.
    fn background(&self, args: &[&str]) -> Background {
        let mut child = self
            .command(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (sender, lines) = mpsc::channel();
        forward_lines(child.stdout.take().unwrap(), "", sender.clone());
        // Its complaints, such as why it subscribed again, show among the lines when a step fails.
        forward_lines(child.stderr.take().unwrap(), "stderr: ", sender);
        Background {
            child,
            lines,
            seen: Vec::new(),
        }
    }
}

/// A command of the example that runs until it is dropped, such as `subscribe` or `hold`, and the lines it
/// printed.
struct Background {
    child: Child,
    lines: Receiver<String>,
    seen: Vec<String>,
}

impl Background {
    /// The next line of JSON that `wanted` accepts, skipping the others.
    fn next_where(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let Ok(line) = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            else {
                panic!("the example printed no {what}; it printed:\n{}", self.seen.join("\n"));
            };
            self.seen.push(line.clone());
            if let Ok(value) = serde_json::from_str::<Value>(&line)
                && wanted(&value)
            {
                return value;
            }
        }
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        // Stopped before the sandbox goes, or it would start the sandbox's daemon again.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Sends each line `from` gives, after `prefix`, until it ends.
fn forward_lines(from: impl Read + Send + 'static, prefix: &'static str, to: Sender<String>) {
    thread::spawn(move || {
        for line in BufReader::new(from).lines().map_while(Result::ok) {
            if to.send(format!("{prefix}{line}")).is_err() {
                return;
            }
        }
    });
}

/// Runs a command that must succeed, and returns its output.
fn run(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?} failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// The entry for `app` in an accounts snapshot.
fn app_entry<'a>(accounts: &'a Value, app: &str) -> &'a Value {
    accounts["apps"]
        .as_array()
        .and_then(|apps| apps.iter().find(|entry| entry["app"] == app))
        .unwrap_or_else(|| panic!("no {app} entry in {accounts}"))
}

fn account_names(entry: &Value) -> Vec<&str> {
    entry["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|account| account["name"].as_str())
        .collect()
}
