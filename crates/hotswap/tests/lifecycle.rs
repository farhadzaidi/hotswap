//! `install`, `uninstall`, and `doctor` with the real binary, in a throwaway machine. Every run passes
//! `--no-service`, needs no service, or has no `systemctl` on `PATH`, so nothing reaches the real service
//! manager. The file isn't named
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
            .contains("Left to do:\n  1. Approve hotswap's hook in Codex: start codex and accept the prompt")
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
    assert!(run.stdout.contains("claude-code: using work\n"), "{}", run.stdout);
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
    assert!(run.stdout.contains("deleted your saved accounts and hotswap's files"));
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
            "Left to do:\n  1. Start a new Claude Code session, so it loads the hooks.\n  \
             2. Add each account you want to switch between: hotswap claude-code login\n"
        ),
        "{}",
        install.stdout
    );

    let doctor = machine.run("doctor");

    let absent = "\nClaude desktop app: not installed\n\nCodex: not installed (no codex command on your PATH)\n\n";
    assert!(doctor.stdout.contains(absent), "{}", doctor.stdout);
}

/// What every command says of Codex when there's no `codex` to run.
const CODEX_NOT_INSTALLED: &str = "codex isn't installed (no codex command on your PATH)";

#[test]
fn without_codex_list_login_and_doctor_all_say_it_isnt_installed_in_the_same_words() {
    let machine = Machine::new();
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

    // doctor gives the app a heading of its own, with the same reason.
    let doctor = machine.run("doctor");
    assert!(
        doctor
            .stdout
            .contains("\nCodex: not installed (no codex command on your PATH)\n\n"),
        "{}",
        doctor.stdout
    );
}

/// What every command says of Claude Code when there's no `claude` to run.
const CLAUDE_CODE_NOT_INSTALLED: &str = "claude-code isn't installed (no claude command on your PATH)";

#[test]
fn without_claude_install_list_login_and_doctor_all_say_claude_code_isnt_installed_in_the_same_words() {
    let machine = Machine::new();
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
        doctor.stdout.starts_with("hotswap ")
            && doctor
                .stdout
                .contains("\n\nClaude Code: not installed (no claude command on your PATH)\n\n"),
        "{}",
        doctor.stdout
    );
}

/// A machine set up with `install`, with `work`, then `personal`, saved for Codex, `personal` active.
fn two_codex_accounts() -> Machine {
    let machine = Machine::new();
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
fn reset_without_an_app_leaves_out_an_absent_app_unmentioned_and_spends_with_the_other() {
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
    assert_eq!(run.stderr, "");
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
    assert!(run.stdout.starts_with("hotswap "), "{}", run.stdout);
    for line in [
        "\n\n  ✓ installed at ~/.local/bin/hotswap\n  ✓ running\n",
        "  ! hotswap won't start at login\n      set that up with hotswap install\n",
        "  ! debug overrides are set in settings.json:\n      debug.endpoints.anthropic: ",
        "\nClaude Code 2.1.0\n\n  ✓ hooks installed\n  ✓ 2 saved accounts, using personal\n\n",
        "\nClaude desktop app: not installed\n\n",
        "\nCodex 0.50.0\n\n  ✓ hooks installed\n",
        "  ! no saved accounts, so there's nothing to switch to\n      add one with hotswap codex login\n",
        "  ! not logged in\n      sign in with hotswap codex login\n",
    ] {
        assert!(run.stdout.contains(line), "{line:?}\n{}", run.stdout);
    }
    assert!(run.stdout.ends_with("\nNo problems.\n"), "{}", run.stdout);
    assert!(!run.stdout.contains('✗'), "{}", run.stdout);
}

#[test]
fn doctor_fails_without_the_daemon_or_the_hooks_and_starts_no_daemon() {
    let machine = Machine::new();

    let run = machine.run("doctor");

    assert_eq!(run.code, Some(1), "{}", run.stdout);
    for line in [
        "  ✓ installed at ~/.local/bin/hotswap\n",
        "  ✗ the daemon isn't running, so nothing switches\n      start it with hotswap list\n",
        "  ✗ hotswap's hooks are missing, so Claude Code won't switch on its own\n      add them with hotswap \
         install\n",
        "  ✗ hotswap's hook is missing, so Codex won't switch on its own\n      add it with hotswap install\n",
        "\nClaude desktop app: not installed\n\n",
        "\n4 problems.\n",
    ] {
        assert!(run.stdout.contains(line), "{line:?}\n{}", run.stdout);
    }
    assert!(!machine.socket().exists());
}

#[test]
fn install_run_from_a_package_managers_link_points_the_hooks_at_that_link_and_doctor_passes() {
    let machine = Machine::new();
    machine.claude_code_signs_in(WORK);
    assert!(machine.run("list").succeeded());
    machine.claude_code_signs_in(PERSONAL);
    machine.approve_codex_hook();
    let brew = machine.root().join("homebrew/bin");
    let link = Machine::link_binary(&brew);

    let install = machine.run_by_name(&brew, "install --no-service");

    assert!(install.succeeded(), "{install:?}");
    let program = link.display();
    assert_eq!(
        read_json(&machine.claude_settings_path())["hooks"]["Stop"][0]["hooks"][0]["command"],
        format!("{program} hook claude-code stop")
    );
    assert_eq!(
        read_json(&machine.codex_hooks_path())["hooks"]["Stop"][0]["hooks"][0]["command"],
        format!("{program} hook codex stop")
    );
    assert!(!install.stdout.contains("to PATH"), "{}", install.stdout);

    let doctor = machine.run_by_name(&brew, "doctor");

    assert_eq!(doctor.code, Some(0), "{}", doctor.stdout);
    assert!(
        doctor.stdout.contains(&format!("\n\n  ✓ installed at {program}\n")),
        "{}",
        doctor.stdout
    );
    assert_eq!(
        doctor.stdout.matches("  ✓ hooks installed\n").count(),
        2,
        "{}",
        doctor.stdout
    );
}

#[test]
fn installing_again_from_another_place_moves_every_hook_there_and_asks_codex_to_approve_it_again() {
    let machine = machine_with_other_hooks();
    assert!(machine.run("install --no-service").succeeded());
    machine.approve_codex_hook();
    let brew = machine.root().join("homebrew/bin");
    let link = Machine::link_binary(&brew);

    let install = machine.run_by_name(&brew, "install --no-service");

    assert!(install.succeeded(), "{install:?}");
    let settings = read_json(&machine.claude_settings_path());
    let codex = read_json(&machine.codex_hooks_path());
    let program = link.display().to_string();
    let hotswap_commands: Vec<&str> = [&settings, &codex]
        .into_iter()
        .flat_map(|file| file["hooks"].as_object().unwrap().values())
        .flat_map(|groups| groups.as_array().unwrap())
        .flat_map(|group| group["hooks"].as_array().unwrap())
        .filter_map(|hook| hook["command"].as_str())
        .filter(|command| command.contains("hotswap"))
        .collect();
    assert_eq!(
        hotswap_commands.len(),
        3,
        "one entry per event, none left behind: {hotswap_commands:?}"
    );
    assert!(
        hotswap_commands
            .iter()
            .all(|command| command.starts_with(&format!("{program} hook "))),
        "{hotswap_commands:?}"
    );
    assert_eq!(
        settings["hooks"]["PreToolUse"],
        claude_settings()["hooks"]["PreToolUse"]
    );
    for step in [
        "Approve hotswap's hook in Codex: start codex and accept the prompt",
        "Start a new Claude Code session, so it loads the hooks.",
    ] {
        assert!(install.stdout.contains(step), "{step}\n{}", install.stdout);
    }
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
    assert!(run.stdout.contains(
        "  ✗ disableAllHooks is on in ~/.claude/settings.json, so hotswap can't switch on its own\n      turn it \
         off there\n"
    ));
    assert!(
        run.stdout
            .contains("  ✗ hotswap's hooks are out of date\n      update them with hotswap install\n")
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
    // Both guard against one thing, which one install fixes, so it is said once.
    let line = "  ✗ a switch can stop sessions with \"This session belongs to another account\"\n      fix it with \
                hotswap install\n";
    assert_eq!(run.stdout.matches(line).count(), 1, "{}", run.stdout);

    assert!(machine.run("install --no-service").succeeded());

    let run = machine.run("doctor");
    assert!(!run.stdout.contains('✗'), "{}", run.stdout);
    assert!(read_json(&claude_json).get("oauthAccount").is_some());
}

/// The marked line the install script adds to a startup file.
const PATH_LINE: &str = "export PATH=\"$HOME/.local/bin:$PATH\" # added by the hotswap installer\n";

#[test]
fn uninstall_removes_the_install_scripts_copy_and_the_path_line_it_added() {
    let machine = Machine::new();
    Machine::place_binary(&machine.hotswap());
    let bashrc = machine.home().join(".bashrc");
    fs::write(&bashrc, format!("alias ll='ls -l'\n\n{PATH_LINE}")).unwrap();
    assert!(machine.run("install --no-service").succeeded());

    let run = machine.run("uninstall");

    assert!(run.succeeded(), "{run:?}");
    assert!(!machine.hotswap().exists(), "the script's copy is gone");
    assert!(std::path::Path::new(env!("CARGO_BIN_EXE_hotswap")).exists());
    assert_eq!(fs::read_to_string(&bashrc).unwrap(), "alias ll='ls -l'\n");
    assert!(
        run.stdout
            .ends_with("stopped the daemon\nremoved the PATH line from ~/.bashrc\nremoved ~/.local/bin/hotswap\n"),
        "{}",
        run.stdout
    );
}

#[test]
fn uninstall_removes_a_copy_from_homebrew_with_brew() {
    let machine = Machine::new();
    let prefix = machine.root().join("homebrew");
    let program = prefix.join("Cellar/hotswap/1.2.0/bin/hotswap");
    Machine::place_binary(&program);
    // Homebrew's `brew`, which records what it was asked and removes the formula's folder as it would.
    let brew = prefix.join("bin/brew");
    fs::create_dir_all(prefix.join("bin")).unwrap();
    fs::write(
        &brew,
        format!(
            "#!/bin/sh\necho \"$@\" > '{}'\nrm -rf '{}'\n",
            machine.tmp().join("brew-args").display(),
            prefix.join("Cellar/hotswap").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&brew, fs::Permissions::from_mode(0o755)).unwrap();
    let link = prefix.join("bin/hotswap");
    std::os::unix::fs::symlink("../Cellar/hotswap/1.2.0/bin/hotswap", &link).unwrap();
    fs::write(machine.home().join(".profile"), PATH_LINE).unwrap();

    let run = machine.program(&link).arg("uninstall").output().unwrap();

    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        fs::read_to_string(machine.tmp().join("brew-args")).unwrap(),
        "uninstall hotswap\n"
    );
    assert!(stdout.ends_with("\nremoved hotswap with Homebrew\n"), "{stdout}");
    assert!(!program.exists());
    assert!(
        machine.hotswap().exists(),
        "the copy at the script's path isn't Homebrew's"
    );
    assert_eq!(
        fs::read_to_string(machine.home().join(".profile")).unwrap(),
        PATH_LINE,
        "only removing the script's copy takes its PATH line"
    );
}

#[test]
fn uninstall_leaves_a_program_it_did_not_put_there_and_says_to_delete_it() {
    let machine = Machine::new();
    // The machine's `~/.local/bin/hotswap` is a link to the binary under test, which is elsewhere.
    let binary = fs::canonicalize(env!("CARGO_BIN_EXE_hotswap")).unwrap();

    let run = machine.run("uninstall");

    assert!(run.succeeded(), "{run:?}");
    assert!(
        run.stdout
            .ends_with(&format!("\nto remove hotswap itself, delete {}\n", binary.display())),
        "{}",
        run.stdout
    );
    assert!(binary.exists());
    assert!(machine.hotswap().exists());
}

#[cfg(target_os = "linux")]
#[test]
fn without_systemd_install_fails_saying_hotswap_needs_it_and_uninstall_still_removes_everything() {
    let machine = Machine::new();
    Machine::place_binary(&machine.hotswap());
    assert!(machine.run("install --no-service").succeeded());
    // A unit for this home, as an earlier build's install left it before it found no systemctl.
    let unit = machine.home().join(".config/systemd/user/hotswap.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    fs::write(
        &unit,
        format!(
            "[Service]\nExecStart=\"{}\" daemon\nEnvironment=\"HOTSWAP_HOME={}\"\n",
            machine.hotswap().display(),
            machine.hotswap_home().display()
        ),
    )
    .unwrap();
    let no_systemd = "this system has no systemd user service manager (no systemctl), so hotswap can't keep \
                      switching in the background; hotswap needs systemd and doesn't fit a system without it";

    let install: support::Run = machine.command_without_systemd("install").output().unwrap().into();
    assert_eq!(install.code, Some(1), "{install:?}");
    assert!(
        install.stderr.contains(&format!(
            "hotswap: couldn't set up the background service: {no_systemd}\n"
        )),
        "{}",
        install.stderr
    );

    let doctor: support::Run = machine.command_without_systemd("doctor").output().unwrap().into();
    assert_eq!(doctor.code, Some(1), "{}", doctor.stdout);
    assert!(
        doctor.stdout.contains(&format!("  ✗ {no_systemd}\n")),
        "{}",
        doctor.stdout
    );

    let uninstall: support::Run = machine.command_without_systemd("uninstall").output().unwrap().into();
    assert!(uninstall.succeeded(), "{uninstall:?}");
    assert!(!uninstall.stdout.contains("background service"), "{}", uninstall.stdout);
    assert!(
        uninstall.stdout.ends_with("removed ~/.local/bin/hotswap\n"),
        "{}",
        uninstall.stdout
    );
    assert!(!machine.hotswap().exists());
    assert!(
        !fs::read_to_string(machine.claude_settings_path())
            .unwrap()
            .contains("hotswap")
    );
}
