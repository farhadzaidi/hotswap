//! The shell hook `hotswap init` prints, run by a real zsh and bash in a pseudo-terminal from `script`: a
//! queued attach for the terminal runs the attach command once, at the next prompt, and nothing runs at a
//! prompt with nothing queued. The hook's program is swapped for a recorder, so no daemon is needed.
#![cfg(unix)]
// A setup step that fails should fail its test.
#![allow(clippy::unwrap_used)]

mod support;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use support::Machine;

/// How long the shell gets to draw its first prompt and run the hook.
const FIRST_PROMPT: Duration = Duration::from_secs(10);

/// Whether a program is on the test machine's `PATH`.
fn installed(program: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {program}")])
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The command that runs `shell` interactively in a pseudo-terminal of `script`'s own.
fn in_a_terminal(shell: &[&str]) -> Command {
    let mut command = Command::new("script");
    if cfg!(target_os = "macos") {
        command.args(["-q", "/dev/null"]).args(shell);
    } else {
        command.args(["-q", "-e", "-c", &shell.join(" "), "/dev/null"]);
    }
    command
}

/// Waits for `path` to hold a line, or for the time to run out.
fn wait_for_a_line(path: &Path, session: &mut Child) -> bool {
    let deadline = Instant::now() + FIRST_PROMPT;
    while Instant::now() < deadline {
        if fs::read_to_string(path).is_ok_and(|calls| calls.ends_with('\n')) {
            return true;
        }
        if session.try_wait().unwrap().is_some() {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Runs the hook for `shell` in a terminal. The shell's startup file loads the hook and queues an attach
/// for its terminal, so the first prompt finds it; two more prompts pass after that. Returns what the hook
/// ran.
///
/// Typed input only goes in after the first prompt: a shell drops what was typed before its line editor
/// starts.
fn hook_runs(shell: &str, startup_file: &str, command: fn(&Path) -> Vec<String>) -> Option<String> {
    for program in ["script", shell] {
        if !installed(program) {
            println!("skipped: {program} isn't installed");
            return None;
        }
    }
    let machine = Machine::new();
    let printed = machine.run(&format!("init {shell}"));
    assert!(printed.succeeded(), "{printed:?}");
    let program = env!("CARGO_BIN_EXE_hotswap");
    let attach = machine.hotswap_home().join("attach");
    assert!(
        printed.stdout.contains(&attach.display().to_string()),
        "{}",
        printed.stdout
    );

    // A recorder in the program's place: it notes its arguments and claims the attach, as the daemon does.
    let calls = machine.root().join("calls");
    let recorder = machine.root().join("recorder");
    fs::write(
        &recorder,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nrm -f '{}'/\"$4\"\n",
            calls.display(),
            attach.display()
        ),
    )
    .unwrap();
    make_executable(&recorder);
    fs::create_dir_all(&attach).unwrap();
    let hook = printed.stdout.replace(program, &recorder.display().to_string());
    let startup = format!("{hook}touch '{}'/\"$_hotswap_key\"\n", attach.display());
    let startup_folder = machine.root().join("startup");
    fs::create_dir_all(&startup_folder).unwrap();
    let startup_path = startup_folder.join(startup_file);
    fs::write(&startup_path, startup).unwrap();

    let command = command(&startup_path);
    let command: Vec<&str> = command.iter().map(String::as_str).collect();
    let mut session = in_a_terminal(&command)
        .env("HOME", machine.home())
        .env("ZDOTDIR", &startup_folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = session.stdin.take().unwrap();
    let ran = wait_for_a_line(&calls, &mut session);
    if ran {
        input.write_all(b"true\n").unwrap();
        thread::sleep(Duration::from_millis(300));
        input.write_all(b"true\n").unwrap();
        thread::sleep(Duration::from_millis(300));
        input.write_all(b"exit\n").unwrap();
    } else {
        let _ = session.kill();
    }
    drop(input);
    session.wait().unwrap();
    assert!(ran, "the hook ran nothing at the first prompt");
    Some(fs::read_to_string(&calls).unwrap_or_default())
}

fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn assert_ran_once(calls: &str) {
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines.len(), 1, "{calls:?}");
    assert!(lines[0].starts_with("remote attach --queued "), "{calls:?}");
    let key = lines[0].trim_start_matches("remote attach --queued ");
    assert!(!key.is_empty() && !key.contains('/'), "{key:?}");
}

#[test]
fn the_zsh_hook_runs_a_queued_attach_once_at_the_next_prompt() {
    // `-d` skips the system's startup files; `ZDOTDIR` points zsh at the test's own `.zshrc`.
    let command = |_: &Path| ["zsh", "-d", "-i"].map(String::from).to_vec();
    if let Some(calls) = hook_runs("zsh", ".zshrc", command) {
        assert_ran_once(&calls);
    }
}

#[test]
fn the_bash_hook_runs_a_queued_attach_once_at_the_next_prompt() {
    let command = |startup: &Path| {
        let startup = startup.display().to_string();
        ["bash", "--noprofile", "--rcfile", &startup, "-i"]
            .map(String::from)
            .to_vec()
    };
    if let Some(calls) = hook_runs("bash", "bashrc", command) {
        assert_ran_once(&calls);
    }
}
