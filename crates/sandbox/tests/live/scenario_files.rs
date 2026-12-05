//! Every shipped scenario file, run end to end by the `sandbox` tool against the real binary, so none of
//! them rots. Each runs in a sandbox of its own, which is stopped and removed however the test ends.

use std::path::{Path, PathBuf};

use crate::{Teardown, assert_nothing_left, build_hotswap, sandbox, sandbox_root};

fn scenarios() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("scenarios")
}

/// Runs the scenario and checks that it passed and left no process behind.
fn passes(name: &str) {
    build_hotswap();
    let root = sandbox_root(name);
    let teardown = Teardown(root.clone());
    let run = sandbox(&root)
        .arg("run")
        .arg(scenarios().join(format!("{name}.scenario")))
        .output()
        .unwrap();
    drop(teardown);
    let transcript = format!(
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(run.status.success(), "{transcript}");
    assert_nothing_left(&root);
}

#[test]
fn a_limit_on_an_out_account_switches_and_wakes_the_session() {
    passes("limit-switch");
}

#[test]
fn an_account_at_ninety_percent_switches_early_without_a_wake() {
    passes("early-switch");
}

#[test]
fn signing_in_to_an_out_account_switches_to_one_with_room() {
    passes("signin-out-account");
}

#[test]
fn with_every_account_out_the_hook_waits_for_the_first_one_back() {
    passes("every-account-out");
}

#[test]
fn a_headless_session_at_a_limit_is_handed_to_the_session_that_started_it() {
    passes("headless-handoff");
}

#[test]
fn a_codex_limit_switches_restarts_the_daemon_and_continues_the_thread() {
    passes("codex-limit-switch");
}

#[test]
fn a_codex_account_at_ninety_percent_switches_early() {
    passes("codex-early-switch");
}

#[test]
fn a_codex_limit_that_runs_no_hook_is_found_in_the_rollout_and_continued() {
    passes("codex-limit-without-hook");
}

#[test]
fn a_banked_reset_shows_in_the_list_and_reset_spends_it() {
    passes("reset");
}

#[cfg(target_os = "macos")]
#[test]
fn a_desktop_switch_restores_the_other_accounts_entries_and_cookies() {
    passes("desktop-switch");
}

#[test]
fn every_shipped_scenario_has_a_test() {
    let tested = [
        "codex-early-switch",
        "codex-limit-switch",
        "codex-limit-without-hook",
        "desktop-switch",
        "early-switch",
        "every-account-out",
        "headless-handoff",
        "limit-switch",
        "reset",
        "signin-out-account",
    ];
    let mut shipped: Vec<String> = std::fs::read_dir(scenarios())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "scenario"))
        .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    shipped.sort();
    assert_eq!(shipped, tested);
}
