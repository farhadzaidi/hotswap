//! The real hook client and daemon, in a throwaway machine: limits, wakes, and login watching.
//! Its fakes are shell scripts and its daemon is on a Unix socket; `windows.rs` covers Windows.
#![cfg(unix)]

mod support;

use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use support::{Account, Machine, Run, hook_input};

const WORK: Account = Account("work");
const PERSONAL: Account = Account("personal");

#[test]
fn a_hook_with_no_daemon_exits_0_at_once_silently_and_starts_none() {
    let machine = Machine::new();
    let started = Instant::now();

    let run = machine.hook("claude-code stop-failure", &hook_input("s1"), &[]);

    assert_eq!(run.code, Some(0));
    assert!(run.stdout.is_empty() && run.stderr.is_empty(), "{run:?}");
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(!machine.socket().exists());
}

#[test]
fn a_hook_with_unexpected_arguments_still_exits_0() {
    let machine = Machine::new();
    for args in ["hook", "hook nonsense", "hook claude-code stop --what -x"] {
        let output = machine.command(args).stdin(Stdio::null()).output().unwrap();
        assert!(output.status.success(), "{args}");
        assert!(output.stderr.is_empty(), "{args}");
    }
}

/// Lists with auto-swap off, so the list's own reading of an out account doesn't switch before the hook
/// under test does.
fn list_without_auto_swap(machine: &Machine) {
    assert!(machine.run("auto off").succeeded());
    assert!(machine.run("list").succeeded());
    assert!(machine.run("auto on").succeeded());
}

#[test]
fn a_failed_turn_on_an_out_account_switches_and_wakes_the_session_after_the_settle_time() {
    let machine = Machine::new();
    machine.set_debug("settle_seconds", json!(1));
    machine.claude_code_signs_in(WORK);
    assert!(machine.run("list").succeeded());
    machine.claude_code_signs_in(PERSONAL);
    machine.services.set_usage(PERSONAL, 100.0, 20.0);
    list_without_auto_swap(&machine);
    let started = Instant::now();

    let run = machine.hook("claude-code stop-failure", &hook_input("s1"), &[]);

    assert_eq!(run.code, Some(2), "{run:?}");
    assert!(
        run.stderr
            .starts_with("[hotswap] A usage limit may have interrupted your last turn. Your current account, work,"),
        "{run:?}"
    );
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "the wake waits for the settle time"
    );
    assert_eq!(machine.claude_code_active().as_deref(), Some("work"));
    assert!(
        machine
            .log()
            .contains("claude-code: limit hit, the active account is out (5h 100%, 7d 20%): personal -> work")
    );
}

#[test]
fn a_hook_that_ends_while_its_wake_waits_has_the_wake_dropped() {
    let machine = Machine::new();
    machine.set_debug("settle_seconds", json!(3));
    machine.set_debug("log", json!(true));
    machine.claude_code_signs_in(WORK);
    assert!(machine.run("list").succeeded());
    machine.claude_code_signs_in(PERSONAL);
    machine.services.set_usage(PERSONAL, 100.0, 20.0);
    list_without_auto_swap(&machine);
    let mut child = machine
        .command("hook claude-code stop-failure")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(hook_input("s1").to_string().as_bytes()).unwrap();
    drop(stdin);
    assert!(machine.log_shows("personal -> work"));

    child.kill().unwrap();
    child.wait().unwrap();

    assert!(machine.log_shows("debug claude-code: dropped the wake for session s1: its hook ended"));
}

#[test]
fn a_hook_whose_wake_waits_when_the_daemon_stops_exits_0_silently() {
    let machine = Machine::new();
    machine.set_debug("settle_seconds", json!(30));
    machine.claude_code_signs_in(WORK);
    assert!(machine.run("list").succeeded());
    machine.claude_code_signs_in(PERSONAL);
    machine.services.set_usage(PERSONAL, 100.0, 20.0);
    list_without_auto_swap(&machine);
    let mut child = machine
        .command("hook claude-code stop-failure")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(hook_input("s1").to_string().as_bytes()).unwrap();
    drop(stdin);
    assert!(machine.log_shows("personal -> work"));
    let started = Instant::now();

    assert!(machine.shut_down_daemon());

    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty(), "{output:?}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "it didn't wait out the settle time"
    );
}

#[test]
fn a_session_that_bypasses_the_saved_login_never_reaches_the_daemon() {
    let machine = Machine::new();
    assert!(machine.run("debug on").succeeded());

    let bypassed = machine.hook(
        "claude-code stop-failure",
        &hook_input("bypassed"),
        &[("ANTHROPIC_API_KEY", "sk-test")],
    );
    let plain = machine.hook("claude-code stop", &hook_input("plain"), &[]);

    assert_eq!(bypassed.code, Some(0));
    assert_eq!(bypassed.stderr, "");
    assert_eq!(plain.code, Some(0));
    // The daemon handles events in order, so once the second is logged the first would have been too.
    assert!(machine.log_shows("turn completed in session plain"));
    assert!(!machine.log().contains("session bypassed"));
}

#[test]
fn a_session_whose_hooks_are_off_exits_0_without_reading_its_input_or_reaching_the_daemon() {
    let machine = Machine::new();
    assert!(machine.run("debug on").succeeded());
    let mut off = machine
        .command("hook claude-code stop-failure")
        .env("HOTSWAP_HOOKS", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Its input stays open and empty, so a hook that read it would still be waiting.
    let input = off.stdin.take().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while off.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the hook read its input");
        thread::sleep(Duration::from_millis(10));
    }
    drop(input);
    let off: Run = off.wait_with_output().unwrap().into();

    let plain = machine.hook("claude-code stop", &hook_input("plain"), &[("HOTSWAP_HOOKS", "on")]);

    assert_eq!(off.code, Some(0));
    assert!(off.stdout.is_empty() && off.stderr.is_empty(), "{off:?}");
    assert_eq!(plain.code, Some(0));
    // The daemon handles events in order, so once the second is logged the first would have been too.
    assert!(machine.log_shows("turn completed in session plain"));
    assert!(!machine.log().contains("hit a usage limit"));
}

#[test]
fn input_that_arrives_late_on_a_non_blocking_standard_input_is_read() {
    let machine = Machine::new();
    assert!(machine.run("debug on").succeeded());
    let (mut ours, theirs) = UnixStream::pair().unwrap();
    theirs.set_nonblocking(true).unwrap();
    let child = machine
        .command("hook claude-code stop")
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    thread::sleep(Duration::from_millis(200));
    ours.write_all(hook_input("late").to_string().as_bytes()).unwrap();
    drop(ours);
    let output = child.wait_with_output().unwrap();

    assert!(output.status.success());
    assert!(machine.log_shows("debug claude-code: turn completed in session late"));
}

#[test]
fn a_login_claude_code_makes_by_itself_is_saved_by_the_daemon() {
    let machine = Machine::new();
    // Starts the daemon before Claude Code has made its folder.
    assert!(machine.run("auto").succeeded());

    machine.claude_code_signs_in(WORK);

    assert!(machine.log_shows("claude-code: saved work"), "{}", machine.log());
}
