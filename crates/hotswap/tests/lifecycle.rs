//! `install`, `uninstall`, and `doctor` with the real binary, in a throwaway machine. Every run passes
//! `--no-service` or needs no service, so nothing reaches the real service manager. The file isn't named
//! for `install`, because Windows runs a program with `install` in its name only as an administrator.
//! Its fakes are shell scripts and its daemon is on a Unix socket; `windows.rs` covers Windows.
#![cfg(unix)]

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use hotswap_sandbox::services::FakeReset;
use serde_json::{Value, json};
use support::{Account, Machine, read_json, set_mode, write_json};

const WORK: Account = Account("work");
const PERSONAL: Account = Account("personal");

/// The command a hook runs in this machine.
fn command(machine: &Machine, args: &str) -> String {
    format!("{}/hotswap hook {args}", machine.install_folder().display())
}

fn other_hook(command: &str) -> Value {
    json!({"type": "command", "command": command})
}

/// Claude Code settings with other keys around the hooks and hooks of its own.
fn claude_settings() -> Value {
    json!({
        "model": "opus",
        "hooks": {
            "Stop": [{"hooks": [other_hook("say done")]}],
            "PreToolUse": [{"matcher": "Bash", "hooks": [other_hook("lint")]}],
        },
        "theme": "dark",
    })
}

fn codex_hooks() -> Value {
    json!({"hooks": {"Stop": [{"hooks": [other_hook("notify")]}]}})
}

/// A machine with other hooks in both files, the Claude Code one readable by others.
fn machine_with_other_hooks() -> Machine {
    let machine = Machine::new();
    write_json(&machine.claude_settings_path(), &claude_settings());
    write_json(&machine.codex_hooks_path(), &codex_hooks());
    set_mode(&machine.claude_settings_path(), 0o644);
    machine
}

#[test]
fn install_writes_the_hooks_and_keeps_every_other_hook_and_setting() {
    let machine = machine_with_other_hooks();

    let run = machine.run("install --no-service");

    assert!(run.succeeded(), "{run:?}");
    let settings = read_json(&machine.claude_settings_path());
    let hotswap = |kind: &str| {
        json!({
            "type": "command",
            "command": command(&machine, &format!("claude-code {kind}")),
            "asyncRewake": true,
            "timeout": 21600,
        })
    };
    assert_eq!(
        settings["hooks"]["StopFailure"],
        json!([{"matcher": "rate_limit", "hooks": [hotswap("stop-failure")]}])
    );
    assert_eq!(
        settings["hooks"]["Stop"],
        json!([{"hooks": [other_hook("say done")]}, {"hooks": [hotswap("stop")]}])
    );
    assert_eq!(
        settings["hooks"]["PreToolUse"],
        claude_settings()["hooks"]["PreToolUse"]
    );
    assert_eq!(settings["env"], json!({"CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "1"}));
    let text = fs::read_to_string(machine.claude_settings_path()).unwrap();
    let at = |key: &str| text.find(key).unwrap();
    assert!(
        at("\"model\"") < at("\"hooks\"") && at("\"hooks\"") < at("\"theme\""),
        "{text}"
    );
    let mode = fs::metadata(machine.claude_settings_path())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o644);

    assert_eq!(
        read_json(&machine.codex_hooks_path())["hooks"]["Stop"],
        json!([
            {"hooks": [other_hook("notify")]},
            {"hooks": [{"type": "command", "command": command(&machine, "codex stop")}]},
        ])
    );
    assert!(
        run.stdout
            .contains("installed the hooks in ~/.claude/settings.json and ~/.codex/hooks.json")
    );
    assert!(run.stdout.contains("left the background service alone (--no-service)"));
    assert!(
        run.stdout
            .contains("Left to do, once:\n  1. Codex runs a hook only once you approve it")
    );
    assert!(machine.socket().exists(), "install starts the daemon");
}

#[test]
fn installing_again_leaves_the_files_as_they_were() {
    let machine = machine_with_other_hooks();
    assert!(machine.run("install --no-service").succeeded());
    let first = (
        fs::read(machine.claude_settings_path()).unwrap(),
        fs::read(machine.codex_hooks_path()).unwrap(),
    );

    let run = machine.run("install --no-service");

    assert!(run.succeeded(), "{run:?}");
    assert_eq!(fs::read(machine.claude_settings_path()).unwrap(), first.0);
    assert_eq!(fs::read(machine.codex_hooks_path()).unwrap(), first.1);
}

#[test]
fn install_saves_each_apps_active_login() {
    let machine = Machine::new();
    machine.claude_code_signs_in(WORK);

    let run = machine.run("install --no-service");

    assert!(run.succeeded(), "{run:?}");
    assert!(run.stdout.contains("claude-code: saved work\n"), "{}", run.stdout);
    assert!(run.stdout.contains("codex: not logged in\n"), "{}", run.stdout);
    assert!(machine.log().contains("claude-code: saved work"));
}

#[test]
fn install_with_no_auto_turns_the_auto_swap_default_off() {
    let machine = Machine::new();

    let run = machine.run("install --no-auto --no-service");

    assert!(run.succeeded(), "{run:?}");
    assert!(run.stdout.contains("auto-swap is off; turn it on with hotswap auto on"));
    assert!(machine.run("auto").stdout.starts_with("auto-swap default: off\n"));
}

#[test]
fn uninstall_removes_only_hotswaps_entries_and_stops_the_daemon() {
    let machine = machine_with_other_hooks();
    assert!(machine.run("install --no-service").succeeded());

    let run = machine.run("uninstall");

    assert!(run.succeeded(), "{run:?}");
    assert_eq!(read_json(&machine.claude_settings_path()), claude_settings());
    assert_eq!(read_json(&machine.codex_hooks_path()), codex_hooks());
    assert!(
        run.stdout
            .starts_with("removed hotswap's hooks from ~/.claude/settings.json and ~/.codex/hooks.json\n")
    );
    assert!(run.stdout.contains("stopped the daemon"));
    assert!(!machine.socket().exists());
    assert!(
        machine.hotswap_home().join("settings.json").exists(),
        "only --purge deletes files"
    );
}

#[test]
fn uninstall_keeps_a_dialog_setting_changed_since_install_and_every_other_variable() {
    let machine = Machine::new();
    assert!(machine.run("install --no-service").succeeded());
    let mut settings = read_json(&machine.claude_settings_path());
    settings["env"] = json!({"CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "true", "OTHER": "x"});
    write_json(&machine.claude_settings_path(), &settings);

    assert!(machine.run("uninstall").succeeded());

    assert_eq!(
        read_json(&machine.claude_settings_path()),
        json!({"env": {"CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "true", "OTHER": "x"}})
    );
}

#[test]
fn uninstall_drops_the_hooks_key_it_leaves_empty() {
    let machine = Machine::new();
    assert!(machine.run("install --no-service").succeeded());

    assert!(machine.run("uninstall").succeeded());

    assert_eq!(read_json(&machine.claude_settings_path()), json!({}));
    assert_eq!(read_json(&machine.codex_hooks_path()), json!({}));
    assert!(
        machine
            .run("uninstall")
            .stdout
            .starts_with("no hotswap hooks were installed\n")
    );
}

#[test]
fn uninstall_purge_deletes_saved_logins_and_hotswaps_folder_but_not_the_apps_logins() {
    let machine = Machine::new();
    machine.claude_code_signs_in(WORK);
    assert!(machine.run("install --no-service").succeeded());
    assert!(machine.hotswap_home().join("vault/claude-code").exists());

    let run = machine.run("uninstall --purge");

    assert!(run.succeeded(), "{run:?}");
    assert!(
        run.stdout
            .contains("deleted the saved logins, the vault key, and hotswap's folders")
    );
    // On macOS, Claude Code's tokens are a password-store item, which `file_stores` keeps in hotswap's
    // folder; the folder stays for it.
    let left: Vec<_> = std::fs::read_dir(machine.hotswap_home())
        .map(|entries| entries.map(|entry| entry.unwrap().file_name()).collect())
        .unwrap_or_default();
    let expected: &[&str] = if cfg!(target_os = "macos") {
        &["password-store"]
    } else {
        &[]
    };
    assert_eq!(left, expected);
    assert_eq!(machine.claude_code_active().as_deref(), Some("work"));
}

/// A machine set up as a user's would be: the binary installed, two Claude Code accounts saved, the
/// hooks installed, and the Codex hook approved.
fn healthy_machine() -> Machine {
    let machine = Machine::new();
    machine.install_binary();
    machine.claude_code_signs_in(WORK);
    assert!(machine.run("list").succeeded());
    machine.claude_code_signs_in(PERSONAL);
    machine.approve_codex_hook();
    assert!(machine.run("install --no-service").succeeded());
    machine
}

#[test]
fn without_codex_install_still_writes_its_hook_but_install_and_doctor_say_nothing_else_about_it() {
    let machine = Machine::new();
    machine.install_binary();
    machine.uninstall_codex();

    let install = machine.run("install --no-service");

    assert!(install.succeeded(), "{install:?}");
    assert_eq!(
        read_json(&machine.codex_hooks_path())["hooks"]["Stop"],
        json!([{"hooks": [{"type": "command", "command": command(&machine, "codex stop")}]}])
    );
    assert!(!install.stdout.contains("codex:"), "{}", install.stdout);
    assert!(
        install.stdout.ends_with(
            "Left to do, once:\n  1. Start a new Claude Code session, so it loads the hooks.\n  \
             2. Sign in to each of your accounts once: hotswap claude-code login.\n"
        ),
        "{}",
        install.stdout
    );

    let doctor = machine.run("doctor");

    let absent = format!(
        "\nclaude-desktop\n  ! claude-desktop: not installed at {}\n\ncodex\n  ! {CODEX_NOT_INSTALLED}\n",
        machine.desktop_app().display()
    );
    assert!(doctor.stdout.ends_with(&absent), "{}", doctor.stdout);
}

/// What every command says of Codex when there's no `codex` to run.
const CODEX_NOT_INSTALLED: &str =
    "codex isn't installed: there's no codex command on your PATH; install it to use codex with hotswap";

#[test]
fn without_codex_list_login_and_doctor_all_say_it_isnt_installed_in_the_same_words() {
    let machine = Machine::new();
    machine.install_binary();
    machine.uninstall_codex();
    assert!(machine.run("install --no-service").succeeded());

    for args in ["list", "codex"] {
        let run = machine.run(args);
        assert!(run.succeeded(), "{args}: {run:?}");
        let codex = run.stdout.split("CODEX\n").nth(1).unwrap_or_default();
        assert_eq!(
            codex,
            format!("\n  ! {CODEX_NOT_INSTALLED}\n\n"),
            "{args}: {}",
            run.stdout
        );
    }

    let login = machine.run("codex login");
    assert_eq!(login.code, Some(1), "{login:?}");
    assert_eq!(login.stderr, format!("hotswap: {CODEX_NOT_INSTALLED}\n"));
    // The sign-in it began is cancelled, so its folder is gone.
    assert!(!machine.hotswap_home().join("sign-in").exists());

    let doctor = machine.run("doctor");
    assert!(
        doctor
            .stdout
            .ends_with(&format!("\ncodex\n  ! {CODEX_NOT_INSTALLED}\n")),
        "{}",
        doctor.stdout
    );
}

/// What every command says of Claude Code when there's no `claude` to run.
const CLAUDE_CODE_NOT_INSTALLED: &str = "claude-code isn't installed: there's no claude command on your PATH; \
                                         install it to use claude-code with hotswap";

#[test]
fn without_claude_install_list_login_and_doctor_all_say_claude_code_isnt_installed_in_the_same_words() {
    let machine = Machine::new();
    machine.install_binary();
    machine.uninstall_claude();

    let install = machine.run("install --no-service");
    assert!(install.succeeded(), "{install:?}");
    assert!(!install.stdout.contains("claude-code"), "{}", install.stdout);

    for args in ["list", "claude-code"] {
        let run = machine.run(args);
        assert!(run.succeeded(), "{args}: {run:?}");
        assert!(
            run.stdout.contains(&format!("\n  ! {CLAUDE_CODE_NOT_INSTALLED}\n")),
            "{args}: {}",
            run.stdout
        );
        let claude = run.stdout.split("CODEX").next().unwrap_or_default();
        assert!(!claude.contains("not logged in"), "{args}: {}", run.stdout);
    }

    let login = machine.run("claude-code login");
    assert_eq!(login.code, Some(1), "{login:?}");
    assert_eq!(login.stderr, format!("hotswap: {CLAUDE_CODE_NOT_INSTALLED}\n"));

    let doctor = machine.run("doctor");
    assert!(
        doctor
            .stdout
            .contains(&format!("\nclaude-code\n  ! {CLAUDE_CODE_NOT_INSTALLED}\n\n")),
        "{}",
        doctor.stdout
    );
}

/// A machine set up with `install`, with `work`, then `personal`, saved for Codex, `personal` active.
fn two_codex_accounts() -> Machine {
    let machine = Machine::new();
    machine.install_binary();
    assert!(machine.run("install --no-service").succeeded());
    for account in [WORK, PERSONAL] {
        machine.codex_login_waits_for(account);
        let login = machine.run("codex login");
        assert!(login.succeeded(), "{login:?}");
    }
    machine
}

#[test]
fn without_its_command_the_commands_on_an_apps_live_login_refuse_without_asking_the_daemon() {
    let machine = two_codex_accounts();
    machine.uninstall_codex();
    machine.uninstall_claude();
    assert!(machine.shut_down_daemon());
    let starts = machine.daemon_starts();

    for (args, line) in [
        ("codex use work", CODEX_NOT_INSTALLED),
        ("codex next", CODEX_NOT_INSTALLED),
        ("codex reset work", CODEX_NOT_INSTALLED),
        ("codex login", CODEX_NOT_INSTALLED),
        ("claude-code use work", CLAUDE_CODE_NOT_INSTALLED),
    ] {
        let run = machine.run(args);
        assert_eq!(run.code, Some(1), "{args}: {run:?}");
        assert_eq!(run.stdout, "", "{args}");
        assert_eq!(run.stderr, format!("hotswap: {line}\n"), "{args}");
    }
    // Any request would have started a daemon again.
    assert_eq!(machine.daemon_starts(), starts, "{}", machine.log());
    assert_eq!(machine.codex_active().as_deref(), Some("personal"));
}

#[test]
fn without_codex_its_saved_logins_can_still_be_renamed_and_removed() {
    let machine = two_codex_accounts();
    machine.uninstall_codex();

    for (args, out) in [
        ("codex rename work job", "renamed work to job\n"),
        ("codex remove job", "codex: removed job\n"),
    ] {
        let run = machine.run(args);
        assert!(run.succeeded(), "{args}: {run:?}");
        assert_eq!(run.stdout, out, "{args}");
    }
}

#[test]
fn reset_without_an_app_leaves_out_an_absent_app_with_a_note_and_spends_with_the_other() {
    let machine = two_codex_accounts();
    // `work` is saved for Claude Code too, which would make `reset work` ask which app.
    machine.claude_code_signs_in(WORK);
    assert!(machine.run("claude-code list").succeeded());
    machine.services.set_usage(WORK, 100.0, 30.0);
    machine
        .services
        .set_resets(WORK, &[FakeReset::full("g_full", "full", 1)]);
    machine.uninstall_codex();

    let run = machine.run("reset work");

    assert!(run.succeeded(), "{run:?}");
    assert_eq!(run.stderr, format!("{CODEX_NOT_INSTALLED}\n"));
    // Anthropic says what it cleared, so Claude Code spent it.
    assert!(
        run.stdout
            .starts_with("  ✓ Spent a full reset on work: cleared 5h and weekly\n"),
        "{}",
        run.stdout
    );
}

#[test]
fn doctor_passes_a_healthy_setup_and_warns_about_what_is_only_unusual() {
    let machine = healthy_machine();

    let run = machine.run("doctor");

    assert_eq!(run.code, Some(0), "{}", run.stdout);
    for line in [
        "hotswap\n",
        "  ✓ installed at ~/.local/bin/hotswap, on PATH\n",
        "  ✓ the daemon is running\n",
        "  ! the background service isn't installed",
        "  ! debug overrides are set: debug.endpoints.anthropic",
        "\nclaude-code\n  ✓ no setup problem\n  ✓ 2.1.0 (Claude Code)\n",
        "  ✓ the hooks in ~/.claude/settings.json are current\n",
        "  ✓ Claude Code's session-account dialog is off (CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG in \
         ~/.claude/settings.json)\n",
        "  ✓ active account: personal\n  ✓ 2 saved logins\n",
        "  ✓ ~/.claude.json approves the session moves between all 2 saved accounts\n",
        "\nclaude-desktop\n  ! claude-desktop: not installed at",
        "\ncodex\n  ✓ no setup problem\n  ✓ codex-cli 0.50.0\n",
        "  ✓ the hooks in ~/.codex/hooks.json are current\n  ✓ Codex has approved the hook\n",
        "  ! not logged in\n",
    ] {
        assert!(run.stdout.contains(line), "{line:?}\n{}", run.stdout);
    }
    assert!(!run.stdout.contains('✗'), "{}", run.stdout);
}

#[test]
fn doctor_fails_without_the_binary_the_daemon_or_the_hooks_and_starts_no_daemon() {
    let machine = Machine::new();

    let run = machine.run("doctor");

    assert_eq!(run.code, Some(1), "{}", run.stdout);
    for line in [
        "  ✗ nothing is installed at ~/.local/bin/hotswap",
        "  ✗ the daemon isn't running",
        "  ✗ ~/.claude/settings.json lacks hotswap's StopFailure and Stop hooks; run hotswap install\n",
        "  ✗ ~/.codex/hooks.json lacks hotswap's Stop hook; run hotswap install\n",
        "  ! the accounts are unknown while the daemon isn't running\n",
    ] {
        assert!(run.stdout.contains(line), "{line:?}\n{}", run.stdout);
    }
    assert!(!machine.socket().exists());
}

#[test]
fn doctor_fails_when_claude_code_turns_every_hook_off_or_a_hook_is_outdated() {
    let machine = healthy_machine();
    let mut settings = read_json(&machine.claude_settings_path());
    settings["disableAllHooks"] = json!(true);
    settings["hooks"]["Stop"][0]["hooks"][0]["timeout"] = json!(60);
    write_json(&machine.claude_settings_path(), &settings);

    let run = machine.run("doctor");

    assert_eq!(run.code, Some(1), "{}", run.stdout);
    assert!(
        run.stdout
            .contains("  ✗ disableAllHooks is on in ~/.claude/settings.json, so no hook runs\n")
    );
    assert!(
        run.stdout
            .contains("  ✗ ~/.claude/settings.json has an outdated hotswap Stop hook; run hotswap install\n")
    );
}

#[test]
fn doctor_fails_without_the_session_move_approvals_or_the_dialog_setting_and_install_restores_both() {
    let machine = healthy_machine();
    let claude_json = machine.home().join(".claude.json");
    let mut config = read_json(&claude_json);
    config.as_object_mut().unwrap().remove("approvedAccountMoves");
    write_json(&claude_json, &config);
    let mut settings = read_json(&machine.claude_settings_path());
    settings.as_object_mut().unwrap().remove("env");
    write_json(&machine.claude_settings_path(), &settings);

    let run = machine.run("doctor");

    assert_eq!(run.code, Some(1), "{}", run.stdout);
    for line in [
        "  ✗ ~/.claude/settings.json doesn't set CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG, so a session can stop with \
         \"This session belongs to another account\" after a switch; run hotswap install\n",
        "  ✗ ~/.claude.json doesn't approve 2 of the 2 session moves between saved accounts, so a switch can stop \
         sessions with \"This session belongs to another account\"; run hotswap install\n",
    ] {
        assert!(run.stdout.contains(line), "{line:?}\n{}", run.stdout);
    }

    assert!(machine.run("install --no-service").succeeded());

    let run = machine.run("doctor");
    assert!(!run.stdout.contains('✗'), "{}", run.stdout);
    assert!(read_json(&claude_json).get("oauthAccount").is_some());
}
