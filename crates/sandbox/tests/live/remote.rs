//! `hotswap remote` end to end, in a live sandbox: the real binary and daemon, and the `claude` stand-in as
//! the remote config's sign-in, Claude Code's background sessions and background process, and a local
//! session; the remote config's limit hook; and `doctor`'s remote section.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::{Teardown, assert_nothing_left, build_hotswap, sandbox, sandbox_root};
use serde_json::{Value, json};

/// How long a step gets to show its result. Generous, because it only runs out when the step fails.
const WAIT: Duration = Duration::from_secs(30);

fn run(command: &mut Command) -> Output {
    let output = command.stdin(Stdio::null()).output().unwrap();
    assert!(output.status.success(), "{}", text(&output));
    output
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// A hotswap command in the sandbox, with no terminal.
fn hotswap(root: &Path, args: &[&str]) -> Output {
    sandbox(root)
        .args(["exec", "hotswap"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Runs `hotswap remote` until its text holds `wanted`.
fn remote_shows(root: &Path, wanted: &str) -> String {
    let started = Instant::now();
    loop {
        let shown = text(&hotswap(root, &["remote"]));
        if shown.contains(wanted) {
            return shown;
        }
        assert!(
            started.elapsed() < WAIT,
            "`hotswap remote` never showed {wanted:?}:\n{shown}"
        );
        thread::sleep(Duration::from_millis(200));
    }
}

/// A process the test started, stopped when the test ends.
struct Started(Child);

impl Drop for Started {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(root: &Path, args: &[&str]) -> Started {
    Started(
        sandbox(root)
            .arg("exec")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

/// Claude Code trusts `folder`, as it does once a person accepted its trust dialog there.
fn trust(root: &Path, folder: &Path) {
    let path = root.join("home/.claude.json");
    let mut config: Value = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| json!({}));
    config["projects"][folder.to_string_lossy().as_ref()] = json!({"hasTrustDialogAccepted": true});
    fs::write(&path, config.to_string()).unwrap();
}

/// The sandbox with `phone`, a saved reserve `claude-code` account, signed in to the remote config, `work`
/// active, and a trusted folder for the orchestrator. Returns the folder.
fn remote_ready(root: &Path) -> PathBuf {
    run(sandbox(root).arg("up"));
    for args in [
        ["account", "add", "anthropic", "work"],
        ["account", "add", "anthropic", "phone"],
    ] {
        run(sandbox(root).args(args));
    }
    // Claude Code signs in by itself; listing saves each new active login first.
    for name in ["phone", "work"] {
        run(sandbox(root).args(["signin", "claude-code", name]));
        run(sandbox(root).args(["exec", "hotswap", "list"]));
    }
    run(sandbox(root).args(["exec", "hotswap", "claude-code", "reserve", "phone"]));
    let folder: PathBuf = root.join("work");
    fs::create_dir_all(&folder).unwrap();
    trust(root, &folder);
    folder
}

/// The remote config signs in to `phone`, as `claude auth login` would in a terminal.
fn sign_remote_in(root: &Path) {
    run(sandbox(root).args(["login-as", "phone"]));
    run(sandbox(root)
        .args(["exec", "env"])
        .arg(format!("CLAUDE_CONFIG_DIR={}", root.join("hs/claude-remote").display()))
        .args(["claude", "auth", "login"]));
}

#[test]
fn remote_sets_up_makes_a_session_remote_and_local_follows_the_limit_and_removes_it_all() {
    build_hotswap();
    let root = sandbox_root("remote");
    let teardown = Teardown(root.clone());
    let folder = remote_ready(&root);
    let folder_arg = folder.to_string_lossy().into_owned();
    let config = root.join("hs/claude-remote");

    // Without a terminal, a first setup can't sign in, and leaves nothing behind.
    let first = hotswap(&root, &["remote", "setup", "phone", "--folder", &folder_arg]);
    assert!(!first.status.success());
    assert!(
        text(&first).contains("Remote setup needs a terminal"),
        "{}",
        text(&first)
    );
    assert!(!config.join("settings.json").exists());

    sign_remote_in(&root);
    let set_up = text(&run(sandbox(&root).args([
        "exec",
        "hotswap",
        "remote",
        "setup",
        "phone",
        "--folder",
        &folder_arg,
    ])));
    assert!(
        set_up.contains("✓ Account        phone@example.com (phone · reserve)"),
        "{set_up}"
    );
    assert!(set_up.contains("✓ Orchestrator   \"Remote orchestrator\""), "{set_up}");
    assert_eq!(
        fs::canonicalize(config.join("projects")).unwrap(),
        fs::canonicalize(root.join("home/.claude/projects")).unwrap()
    );
    remote_shows(&root, "connected");

    let session = start(&root, &["claude", "session", "task one"]);
    remote_shows(&root, "LOCAL");
    let moved = text(&hotswap(&root, &["remote", "task one"]));
    assert!(moved.contains("✓ task one ("), "{moved}");
    assert!(moved.contains("): now remote"), "{moved}");
    assert!(moved.contains("hotswap remote attach "), "{moved}");
    let shown = remote_shows(&root, "hotswap remote attach");
    assert!(shown.contains("task one"), "{shown}");

    let attached = text(&hotswap(&root, &["remote", "attach", "task one"]));
    assert!(
        attached.contains("attached ") && attached.contains("claude-remote"),
        "{attached}"
    );

    let back = text(&hotswap(&root, &["remote", "off", "task one"]));
    assert!(back.contains("): now local"), "{back}");

    // Made remote again, then the remote account's limit, as the remote config's hook reports it.
    assert!(text(&hotswap(&root, &["remote", "all"])).contains("): now remote"));
    run(sandbox(&root).args(["usage", "phone", "5h=100"]));
    let mut hook = sandbox(&root)
        .args(["exec", "env"])
        .arg(format!("CLAUDE_CONFIG_DIR={}", config.display()))
        .args(["hotswap", "hook", "claude-code", "remote-stop-failure"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    hook.stdin
        .take()
        .unwrap()
        .write_all(br#"{"session_id":"x","transcript_path":null,"cwd":"/w"}"#)
        .unwrap();
    assert!(hook.wait().unwrap().success());
    let started = Instant::now();
    loop {
        let log = fs::read_to_string(root.join("hs/hotswap.log")).unwrap_or_default();
        if log.contains("): now local") && log.contains("the remote account reached its usage limit") {
            break;
        }
        assert!(started.elapsed() < WAIT, "{log}");
        thread::sleep(Duration::from_millis(200));
    }

    let removed = text(&hotswap(&root, &["remote", "remove"]));
    assert!(removed.contains("Deleted "), "{removed}");
    assert!(!config.exists());
    assert!(text(&hotswap(&root, &["remote"])).contains("Remote isn't set up"));

    drop(session);
    drop(teardown);
    assert_nothing_left(&root);
}

/// `hotswap doctor`'s report, whether or not every check passed.
fn doctor(root: &Path) -> String {
    text(&hotswap(root, &["doctor"]))
}

fn assert_shows(shown: &str, lines: &[&str]) {
    for line in lines {
        assert!(shown.contains(line), "{line:?}\n{shown}");
    }
}

#[test]
fn doctor_checks_the_remote_sign_in_the_remote_hooks_the_orchestrator_and_the_shell_hook() {
    build_hotswap();
    let root = sandbox_root("remote-doctor");
    let teardown = Teardown(root.clone());
    let folder = remote_ready(&root);
    let folder_arg = folder.to_string_lossy().into_owned();
    let config = root.join("hs/claude-remote");

    let before = doctor(&root);
    assert!(!before.contains("\nremote\n"), "{before}");

    sign_remote_in(&root);
    run(sandbox(&root).args(["exec", "hotswap", "remote", "setup", "phone", "--folder", &folder_arg]));
    remote_shows(&root, "connected");
    assert_shows(
        &doctor(&root),
        &[
            "\nremote\n  ✓ the remote config is signed in to phone@example.com (phone · reserve)\n",
            "claude-remote/settings.json are current\n",
            "  ✓ the orchestrator \"Remote orchestrator\" is connected: https://claude.ai/code/session_",
            "  ! the shell hook isn't loaded",
        ],
    );

    // The remote hooks gone: setup writes them again.
    fs::write(config.join("settings.json"), "{}").unwrap();
    assert_shows(
        &doctor(&root),
        &["claude-remote/settings.json lacks hotswap's StopFailure and Stop hooks; run hotswap remote setup\n"],
    );

    run(sandbox(&root).args(["exec", "hotswap", "remote", "remove"]));
    drop(teardown);
    assert_nothing_left(&root);
}
