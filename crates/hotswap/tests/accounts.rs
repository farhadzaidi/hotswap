//! Saving, switching, and signing in to accounts with the real binary, in a throwaway machine.
//! Its fakes are shell scripts and its daemon is on a Unix socket; `windows.rs` covers Windows.
#![cfg(unix)]

mod support;

use std::fs;

use hotswap_sandbox::services::FakeReset;
use support::{Account, Machine, Run};

const WORK: Account = Account("work");
const PERSONAL: Account = Account("personal");

/// A machine with both accounts saved for Claude Code, `personal` active.
fn two_claude_code_accounts() -> Machine {
    let machine = Machine::new();
    machine.claude_code_signs_in(WORK);
    assert!(machine.run("list").succeeded());
    machine.claude_code_signs_in(PERSONAL);
    assert!(machine.run("list").succeeded());
    machine
}

#[test]
fn list_saves_a_claude_code_login_it_finds_and_shows_its_usage() {
    let machine = Machine::new();
    machine.claude_code_signs_in(WORK);
    machine.services.set_usage(WORK, 51.0, 20.0);

    let run = machine.run("claude-code list");

    assert!(run.succeeded(), "{run:?}");
    assert!(run.stdout.contains("CLAUDE CODE"), "{}", run.stdout);
    assert!(
        run.stdout
            .contains("  ● work              READY             5h  ██████░░░░░░   51%"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("    work@example.com                    wk  ██░░░░░░░░░░   20%"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.starts_with("\nCLAUDE CODE\n") && run.stdout.ends_with("\n\n"),
        "{}",
        run.stdout
    );
}

#[test]
fn list_has_no_verbose_view_and_its_json_has_the_whole_email() {
    let machine = Machine::new();
    machine.claude_code_signs_in(WORK);
    let verbose = machine.run("list -v");
    assert_eq!(verbose.code, Some(1));
    assert_eq!(verbose.stderr, "hotswap: unknown option -v; run hotswap help\n");
    assert!(
        machine
            .run("list --json")
            .stdout
            .contains("\"email\": \"work@example.com\"")
    );
}

#[test]
fn reset_spends_only_a_full_reset_and_reset_list_shows_what_is_left() {
    let machine = Machine::new();
    machine.claude_code_signs_in(WORK);
    machine.services.set_usage(WORK, 100.0, 30.0);
    machine.services.set_resets(
        WORK,
        &[
            FakeReset::full("g_full", "full", 1),
            FakeReset {
                blocked: Some("cooldown".into()),
                ..FakeReset::full("g_session", "session", 2)
            },
        ],
    );
    let before = machine.run("claude-code reset list").stdout;
    assert_eq!(
        before,
        "\nCLAUDE CODE   full clears 5h + weekly · 5-hour clears 5h + weekly\n\n  work   full   ×1\n         5-hour ×2   usable in a few minutes\n\n"
    );

    let run = machine.run("reset work");

    assert!(run.succeeded(), "{run:?}");
    assert_eq!(
        run.stdout,
        "  ✓ Spent a full reset on work: cleared 5h and weekly\n  ✓ work now: 5h 0%, 7d 0% · 2 banked resets left\n"
    );
    let after = machine.run("claude-code list").stdout;
    assert!(after.contains("    ↻ 2 5-hour (usable in a few minutes)\n"), "{after}");
    let again = machine.run("claude-code reset work");
    assert_eq!(again.code, Some(1));
    assert_eq!(again.stdout, "");
    assert_eq!(
        again.stderr,
        "  ✗ work has no full reset\n\n      5-hour clears 5h + weekly\n      5-hour ×2   usable in a few minutes\n\n    Next:  try again once a reset can be used\n"
    );
}

#[test]
fn reset_list_of_a_name_no_app_has_fails_with_a_report() {
    let machine = Machine::new();
    machine.claude_code_signs_in(WORK);
    let run = machine.run("reset list nobody");
    assert_eq!(run.code, Some(1));
    assert_eq!(
        run.stderr,
        "  ✗ No saved account is named nobody\n\n    Next:  hotswap list\n"
    );
}

#[test]
fn use_switches_the_active_login_and_says_so() {
    let machine = two_claude_code_accounts();
    assert_eq!(machine.claude_code_active().as_deref(), Some("personal"));

    let run = machine.run("claude-code use work");

    assert!(run.succeeded(), "{run:?}");
    assert_eq!(
        run.stdout,
        "claude-code: switched to work (work@example.com · 5h 0%, 7d 0%)\n"
    );
    assert_eq!(machine.claude_code_active().as_deref(), Some("work"));
    assert_eq!(
        machine.run("claude-code use work").stdout,
        "claude-code: already on work\n"
    );
}

#[test]
fn next_switches_to_the_account_with_the_most_room() {
    let machine = two_claude_code_accounts();
    machine.services.set_usage(WORK, 10.0, 10.0);

    let run = machine.run("claude-code next");

    assert!(run.succeeded(), "{run:?}");
    assert!(
        run.stdout
            .starts_with("claude-code: switched to work (only one with room · work@example.com"),
        "{run:?}"
    );
    assert_eq!(machine.claude_code_active().as_deref(), Some("work"));
}

#[test]
fn next_with_one_account_says_another_is_needed() {
    let machine = Machine::new();
    machine.claude_code_signs_in(WORK);
    let run = machine.run("claude-code next");
    assert_eq!(run.code, Some(1));
    assert_eq!(
        run.stderr,
        "hotswap: claude-code: only one saved account; add another with hotswap claude-code login\n"
    );
}

#[test]
fn rename_and_remove_change_the_list() {
    let machine = two_claude_code_accounts();

    assert_eq!(
        machine.run("claude-code rename work job").stdout,
        "renamed work to job\n"
    );
    let list = machine.run("claude-code list").stdout;
    assert!(list.contains("job"), "{list}");
    // The email still names the old handle; no row is named `work`.
    assert!(!list.contains(" work "), "{list}");

    let refused = machine.run("claude-code remove personal");
    assert_eq!(refused.code, Some(1));
    assert_eq!(
        refused.stderr,
        "hotswap: claude-code: personal is in use; switch away first with hotswap claude-code next\n"
    );
    assert_eq!(
        machine.run("claude-code remove job").stdout,
        "claude-code: removed job\n"
    );
    assert!(!machine.run("claude-code list").stdout.contains("job"));
}

#[test]
fn commands_that_change_claude_code_refuse_while_their_environment_bypasses_the_saved_login() {
    let machine = two_claude_code_accounts();

    // The variable is set in the command's own environment, which the daemon never sees.
    for args in [
        "claude-code use work",
        "claude-code next",
        "claude-code rename work job",
        "claude-code remove work",
        "claude-code login",
    ] {
        let run: Run = machine
            .command(args)
            .env("ANTHROPIC_API_KEY", "key")
            .output()
            .unwrap()
            .into();
        assert_eq!(run.code, Some(1), "{args}: {run:?}");
        assert_eq!(
            run.stderr,
            "hotswap: claude-code: ANTHROPIC_API_KEY is set, so Claude Code ignores your saved accounts; unset it \
             to let hotswap switch Claude Code\n",
            "{args}"
        );
    }

    assert_eq!(machine.claude_code_active().as_deref(), Some("personal"));
    let list = machine.run("claude-code list").stdout;
    assert!(list.contains("work") && !list.contains("job"), "{list}");
    assert!(machine.run("claude-code use work").succeeded());
}

#[test]
fn commands_for_codex_in_the_keyring_or_a_missing_desktop_app_are_refused() {
    let machine = Machine::new();
    fs::create_dir_all(machine.codex_home()).unwrap();
    fs::write(
        machine.codex_home().join("config.toml"),
        "cli_auth_credentials_store = \"keyring\"\n",
    )
    .unwrap();
    let codex = "codex: Codex keeps its login in the system keyring, which hotswap can't switch; remove \
                 cli_auth_credentials_store = \"keyring\" from Codex's config.toml";
    // The desktop app isn't there, which has nothing to fix, so it is refused as every command calls it.
    let desktop = format!("claude-desktop: not installed at {}", machine.desktop_app().display());

    for (args, refusal) in [
        ("codex use work", codex),
        ("codex login", codex),
        ("claude-desktop next", desktop.as_str()),
        ("claude-desktop login", desktop.as_str()),
    ] {
        let run = machine.run(args);
        assert_eq!(run.code, Some(1), "{args}: {run:?}");
        assert_eq!(run.stderr, format!("hotswap: {refusal}\n"), "{args}");
    }
    assert!(!machine.hotswap_home().join("sign-in").exists());
}

#[test]
fn a_missing_desktop_apps_records_commands_still_reach_its_saved_accounts() {
    let machine = Machine::new();
    assert!(machine.run("install --no-service").succeeded());

    // Nothing is saved for the desktop app here, so reaching its accounts at all says no account is
    // named so, where the app's absence used to refuse first.
    for args in ["claude-desktop rename work job", "claude-desktop remove work"] {
        let run = machine.run(args);
        assert_eq!(run.code, Some(1), "{args}: {run:?}");
        assert_eq!(
            run.stderr, "hotswap: claude-desktop: no saved account is named work\n",
            "{args}"
        );
    }
}

#[test]
fn claude_code_login_saves_the_account_claude_signs_in_to() {
    let machine = Machine::new();
    machine.claude_code_signs_in(WORK);
    machine.claude_login_waits_for(PERSONAL);

    let run = machine.run("claude-code login");

    assert!(run.succeeded(), "{run:?}");
    assert_eq!(run.stdout, "claude-code: saved personal\n");
    assert_eq!(machine.claude_code_active().as_deref(), Some("personal"));
    let list = machine.run("claude-code list").stdout;
    assert!(list.contains("work") && list.contains("personal"), "{list}");
}

#[test]
fn codex_login_installs_the_new_login_and_removes_its_sign_in_folder() {
    let machine = Machine::new();
    machine.codex_login_waits_for(WORK);

    let run = machine.run("codex login");

    assert!(run.succeeded(), "{run:?}");
    assert_eq!(run.stdout, "codex: saved work\n");
    assert_eq!(machine.codex_active().as_deref(), Some("work"));
    let sign_in_home = std::fs::read_to_string(machine.sign_in_folder().join("codex-home")).unwrap();
    let sign_in_home = std::path::Path::new(sign_in_home.trim());
    assert_eq!(
        sign_in_home.parent(),
        Some(machine.hotswap_home().join("sign-in").as_path()),
        "{}",
        sign_in_home.display()
    );
    assert!(!sign_in_home.exists());
}

#[test]
fn codex_login_runs_the_configured_command_even_when_codex_is_missing_from_path() {
    let machine = Machine::new();
    let configured = machine.root().join("configured codex");
    fs::rename(machine.bin().join("codex"), &configured).unwrap();
    let file = machine.hotswap_home().join("settings.json");
    let mut settings = support::read_json(&file);
    settings["paths"]["codex"] = serde_json::json!(configured);
    support::write_json(&file, &settings);
    machine.codex_login_waits_for(WORK);

    let run = machine.run("codex login");

    assert!(run.succeeded(), "{run:?}");
    assert_eq!(machine.codex_active().as_deref(), Some("work"));
    assert!(!machine.hotswap_home().join("sign-in").exists());
}

#[test]
fn codex_accounts_switch_like_claude_code_ones() {
    let machine = Machine::new();
    machine.codex_login_waits_for(WORK);
    assert!(machine.run("codex login").succeeded());
    machine.codex_login_waits_for(PERSONAL);
    assert!(machine.run("codex login").succeeded());
    assert_eq!(machine.codex_active().as_deref(), Some("personal"));

    let run = machine.run("codex use work");

    assert!(run.succeeded(), "{run:?}");
    assert!(
        run.stdout.starts_with("codex: switched to work (work@example.com ·"),
        "{run:?}"
    );
    assert_eq!(machine.codex_active().as_deref(), Some("work"));
    let list = machine.run("codex").stdout;
    assert!(
        list.contains("CODEX") && list.contains("● work") && list.contains("personal"),
        "{list}"
    );
}

#[test]
fn a_failed_codex_sign_in_is_cancelled_and_changes_nothing() {
    let machine = Machine::new();
    // No login waits, so the fake `codex login` fails.
    let run = machine.run("codex login");
    assert_eq!(run.code, Some(1));
    let last = run.stderr.lines().last().unwrap_or_default();
    assert!(
        last.starts_with("hotswap: the codex sign-in didn't finish, so nothing was saved"),
        "{run:?}"
    );
    assert!(machine.log_shows("ended: it was cancelled"), "{}", machine.log());
    assert_eq!(machine.codex_active(), None);
    assert!(!machine.hotswap_home().join("sign-in").exists());
}

#[test]
fn a_failed_claude_code_sign_in_is_cancelled_and_changes_nothing() {
    let machine = Machine::new();
    machine.claude_code_signs_in(WORK);
    // No login waits, so the fake `claude auth login` fails.
    let run = machine.run("claude-code login");
    assert_eq!(run.code, Some(1));
    let last = run.stderr.lines().last().unwrap_or_default();
    assert!(
        last.starts_with("hotswap: the claude sign-in didn't finish, so nothing was saved"),
        "{run:?}"
    );
    assert!(machine.log_shows("ended: it was cancelled"), "{}", machine.log());
    assert_eq!(machine.claude_code_active().as_deref(), Some("work"));
}

#[test]
fn ctrl_c_during_the_sign_in_stops_it_and_login_cancels_it() {
    let machine = Machine::new();
    machine.codex_login_waits_for(WORK);
    fs::write(machine.sign_in_folder().join("press-ctrl-c"), "").unwrap();

    let run = machine.run("codex login");

    // The command outlived the interrupt, reported it, and cancelled the sign-in.
    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(
        run.stderr.starts_with("hotswap: the codex sign-in didn't finish"),
        "{run:?}"
    );
    assert!(machine.log_shows("ended: it was cancelled"), "{}", machine.log());
    assert!(!machine.hotswap_home().join("sign-in").exists());
    assert_eq!(machine.codex_active(), None);
}

#[test]
fn a_daemon_start_removes_sign_in_folders_left_from_before() {
    let machine = Machine::new();
    let left = machine.hotswap_home().join("sign-in/0011223344556677");
    fs::create_dir_all(&left).unwrap();
    fs::write(left.join("auth.json"), "{}").unwrap();

    assert!(machine.run("list").succeeded());

    assert!(!machine.hotswap_home().join("sign-in").exists());
}
