//! Command output failures without a daemon or service manager.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

use std::fs::{self, OpenOptions};
use std::path::Path;
use std::process::{Command, Stdio};

use hotswap_sandbox::guards::guarded_settings;

fn command(home: &Path, arg: &str) -> Command {
    let data = home.join("hotswap");
    fs::create_dir_all(&data).unwrap();
    let apps = home.join("apps");
    let settings = guarded_settings(&apps, &apps.join("codex"), "http://127.0.0.1:1");
    fs::write(data.join("settings.json"), settings.to_string()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_hotswap"));
    command
        .env_clear()
        .env("HOME", home)
        .env("HOTSWAP_HOME", data)
        .env("CODEX_HOME", home.join("codex"))
        .env("PATH", home.join("bin"))
        .arg(arg);
    command
}

fn full() -> Stdio {
    OpenOptions::new().write(true).open("/dev/full").unwrap().into()
}

#[test]
fn help_exits_one_and_reports_the_error_when_stdout_is_full() {
    let dir = tempfile::tempdir().unwrap();

    let output = command(dir.path(), "help").stdout(full()).output().unwrap();

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("hotswap: couldn't write the output:"), "{stderr}");
    assert_eq!(stderr.lines().count(), 1);
}

#[test]
fn an_invalid_command_still_exits_one_when_stderr_is_full() {
    let dir = tempfile::tempdir().unwrap();
    let invalid = "not-a-command";
    let usual = command(dir.path(), invalid).output().unwrap();
    assert_eq!(usual.status.code(), Some(1));
    assert!(String::from_utf8(usual.stderr).unwrap().contains("hotswap help"));

    let status = command(dir.path(), invalid).stderr(full()).status().unwrap();

    assert_eq!(status.code(), Some(1));
}
