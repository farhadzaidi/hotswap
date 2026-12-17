//! The real binary's commands and daemon lifecycle, in a throwaway machine.
//! Its fakes are shell scripts and its daemon is on a Unix socket; `windows.rs` covers Windows. The tests in
//! `shared` run here and in `windows.rs` alike.
#![cfg(unix)]
// The helpers' steps fail their test when they fail.
#![allow(clippy::unwrap_used)]

mod shared;
mod support;

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use hotswap_protocol::accounts::{Accounts, App, Usage};
use hotswap_protocol::error::{ErrorCode, ErrorDetails};
use hotswap_protocol::event::{Event, SwitchTrigger};
use hotswap_protocol::frame::{encode, read_frame, write_frame};
use hotswap_protocol::hello::{API_VERSION, ClientHello, ClientInfo, DaemonHello, DaemonInfo};
use hotswap_protocol::reply::{DaemonMessage, Outcome, Progress};
use hotswap_protocol::request::Request;
use hotswap_protocol::sign_in::SignInStep;
use serde_json::{Value, json};
use support::{Account, Machine, Run};

/// A client's hello for the API version `api_version`.
fn hello(api_version: u32) -> ClientHello {
    ClientHello {
        api_version,
        client: ClientInfo {
            name: String::from("test"),
            version: String::from("1"),
        },
    }
}

/// Sends a hello and one message to the running daemon, and returns its hello and the message it answers
/// with, or `None` when it closes the connection instead. Both go in one write, as the client sends them:
/// a daemon that refuses the hello closes the connection, which would break a second write.
fn exchange(machine: &Machine, hello: &ClientHello, message: &Value) -> (DaemonMessage, Option<DaemonMessage>) {
    let (mut stream, daemon_hello) = machine.connect();
    let mut bytes = encode(hello).unwrap();
    bytes.extend(encode(message).unwrap());
    stream.write_all(&bytes).unwrap();
    (daemon_hello, read_frame(&mut stream).ok())
}

/// The error the daemon answers a message with.
fn error_for(machine: &Machine, message: &Value) -> (ErrorCode, Option<ErrorDetails>) {
    match exchange(machine, &hello(API_VERSION), message).1 {
        Some(DaemonMessage::Error { error }) => (error.code, error.details),
        other => panic!("expected an error, got {other:?}"),
    }
}

/// A daemon of another build that says hello with these capabilities, then collects the client's hello and
/// its request, if one comes, until the client closes the connection. It answers nothing.
fn fake_daemon(machine: &Machine, api_version: u32, capabilities: Vec<String>) -> thread::JoinHandle<Vec<Value>> {
    let listener = UnixListener::bind(machine.socket()).unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let hello = DaemonMessage::Hello(DaemonHello {
            api_version,
            daemon: DaemonInfo {
                version: String::from("0.0.1"),
                run_id: String::from("old"),
            },
            capabilities,
        });
        write_frame(&mut stream, &hello).unwrap();
        let mut received = Vec::new();
        while let Ok(message) = read_frame::<_, Value>(&mut stream) {
            let request = message["type"] != "hello";
            received.push(message);
            if request {
                break;
            }
        }
        received
    })
}

#[test]
fn help_works_without_a_daemon_and_starts_none() {
    let machine = Machine::new();
    let run = machine.run("help");
    assert!(run.succeeded(), "{run:?}");
    assert!(run.stdout.contains("<app> use <name>"));
    assert!(!run.stdout.contains("daemon"));
    assert!(!machine.socket().exists());
    assert_eq!(machine.daemon_starts(), 0);
}

#[test]
fn the_first_command_starts_the_daemon_and_later_ones_reuse_it() {
    let machine = Machine::new();
    assert!(machine.run("list").succeeded());
    assert!(machine.run("auto").succeeded());
    assert_eq!(machine.daemon_starts(), 1);
}

#[test]
fn the_socket_and_its_folder_are_for_the_user_only() {
    let machine = Machine::new();
    assert!(machine.run("list").succeeded());
    let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&machine.socket()), 0o600);
    assert_eq!(mode(&machine.hotswap_home()), 0o700);
}

#[test]
fn list_with_no_accounts_says_so_for_each_app() {
    let machine = Machine::new();
    let run = machine.run("list");
    assert!(run.succeeded(), "{run:?}");
    assert!(run.stdout.contains("CLAUDE"));
    assert!(run.stdout.contains("CODEX"));
    assert!(run.stdout.contains("not logged in"));
    assert!(run.stdout.contains("no saved accounts"));
    assert!(!run.stdout.contains('\u{1b}'), "no colors off a terminal");
}

#[test]
fn list_shows_each_apps_setup_problem_instead_of_its_other_notes() {
    let machine = Machine::new();
    std::fs::create_dir_all(machine.codex_home()).unwrap();
    std::fs::write(
        machine.codex_home().join("config.toml"),
        "cli_auth_credentials_store = 'keyring'\n",
    )
    .unwrap();

    // The variable is set in the command's own environment, which the daemon never sees.
    let run: Run = machine
        .command("list")
        .env("ANTHROPIC_API_KEY", "key")
        .output()
        .unwrap()
        .into();

    assert!(run.succeeded(), "{run:?}");
    let notes: Vec<&str> = run
        .stdout
        .lines()
        .filter_map(|line| line.strip_prefix("  ").filter(|note| note.starts_with('!')))
        .collect();
    assert_eq!(
        notes,
        [
            "! code: ANTHROPIC_API_KEY is set, so Claude Code ignores your saved accounts; unset it to let hotswap \
             switch Claude Code"
                .to_owned(),
            format!("! claude-desktop: not installed at {}", machine.desktop_app().display()),
            "! Codex keeps its login in the system keyring, which hotswap can't switch; remove \
             cli_auth_credentials_store = \"keyring\" from Codex's config.toml"
                .to_owned(),
        ]
    );
    assert!(!run.stdout.contains("no saved accounts"), "{run:?}");
}

#[test]
fn a_shutdown_request_stops_the_daemon_and_removes_its_socket() {
    let machine = Machine::new();
    assert!(machine.run("list").succeeded());
    assert!(machine.socket().exists());
    assert!(machine.shut_down_daemon());
    assert!(machine.log().contains("daemon: stopped"));
}

#[test]
fn a_terminate_signal_stops_the_daemon_cleanly() {
    let machine = Machine::new();
    assert!(machine.run("list").succeeded());
    let pid = machine.daemon_pid().to_string();
    assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
    assert!(machine.wait_for_daemon_to_stop());
    assert!(machine.log().contains("daemon: stopped"));
}

#[test]
fn a_second_daemon_leaves_the_running_one_alone() {
    let machine = Machine::new();
    assert!(machine.run("list").succeeded());
    let second = machine.run("daemon");
    assert!(second.succeeded(), "{second:?}");
    assert_eq!(second.stderr, "hotswap: a daemon is already running\n");
    assert!(machine.run("list").succeeded());
    assert_eq!(machine.daemon_starts(), 1);
}

#[test]
fn a_socket_left_by_a_daemon_that_died_is_replaced() {
    let machine = Machine::new();
    assert!(machine.run("list").succeeded());
    let pid = machine.daemon_pid().to_string();
    assert!(Command::new("kill").args(["-KILL", &pid]).status().unwrap().success());
    // The killed daemon couldn't remove its socket; wait until the OS has released its lock.
    thread::sleep(std::time::Duration::from_millis(100));
    assert!(machine.socket().exists());
    let run = machine.run("list");
    assert!(run.succeeded(), "{run:?}");
    assert_eq!(machine.daemon_starts(), 2);
}

#[test]
fn a_daemon_of_another_version_is_reported_with_how_to_fix_it() {
    let machine = Machine::new();
    let old_daemon = fake_daemon(&machine, API_VERSION + 1, vec![String::from("accounts.list")]);
    let run = machine.run("list");
    assert_eq!(run.code, Some(1));
    assert_eq!(
        run.stderr,
        "hotswap: the daemon is a different hotswap version; restart it with hotswap install\n"
    );
    old_daemon.join().unwrap();
}

#[test]
fn errors_print_one_line_and_exit_1() {
    let machine = Machine::new();
    for (args, message) in [
        ("frobnicate", "unknown command frobnicate; run hotswap help"),
        (
            "use work",
            "usage: hotswap <app> use <name>, where <app> is claude-code, claude-desktop, or codex",
        ),
        (
            "claude-code use nobody",
            "claude-code: no saved account is named nobody",
        ),
        (
            "claude-desktop auto off",
            "claude-desktop has no auto-swap; switch it by hand with hotswap claude-desktop next",
        ),
    ] {
        let run = machine.run(args);
        assert_eq!(run.code, Some(1), "{args}: {run:?}");
        assert_eq!(run.stderr, format!("hotswap: {message}\n"), "{args}");
        assert!(run.stdout.is_empty(), "{args}");
    }
}

#[test]
fn debug_shows_logging_and_the_overrides_and_sets_the_early_switch() {
    let machine = Machine::new();
    let run = machine.run("debug on");
    assert!(run.succeeded(), "{run:?}");
    assert!(run.stdout.starts_with("detailed logging: on\n"));
    assert!(run.stdout.contains("debug.file_stores: on"));
    assert!(
        run.stdout
            .contains(&format!("debug.endpoints.anthropic: {}", machine.services.url))
    );
    assert!(machine.run("debug early 70").stdout.contains("debug.early_switch: 70%"));
    assert!(!machine.run("debug early default").stdout.contains("early_switch"));
}

#[test]
fn auto_shows_and_sets_auto_swap() {
    let machine = Machine::new();
    assert_eq!(
        machine.run("codex auto off").stdout,
        "auto-swap default: on\nclaude-code: on (follows the default)\ncodex: off\n"
    );
    assert_eq!(
        machine.run("auto off").stdout,
        "auto-swap default: off\nclaude-code: off (follows the default)\ncodex: off\n"
    );
}

#[test]
fn the_daemon_says_hello_first_with_its_version_and_what_it_handles() {
    let machine = Machine::new();
    assert!(machine.run("auto").succeeded());
    let (_, hello) = machine.connect();
    let DaemonMessage::Hello(hello) = hello else {
        panic!("expected the daemon's hello, got {hello:?}");
    };
    assert_eq!(hello.api_version, API_VERSION);
    assert_eq!(hello.daemon.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(hello.daemon.run_id.len(), 16);
    for capability in [
        "accounts.list",
        "events.subscribe",
        "event.switched",
        "event.daemon_stopping",
    ] {
        assert!(
            hello.capabilities.iter().any(|listed| listed == capability),
            "{capability}"
        );
    }
}

#[test]
fn a_subscriber_hears_a_switch_another_client_makes_then_the_entry_that_changed() {
    let machine = Machine::new();
    machine.claude_code_signs_in(Account("work"));
    assert!(machine.run("list").succeeded());
    machine.claude_code_signs_in(Account("personal"));
    assert!(machine.run("list").succeeded());
    let (mut stream, _) = machine.connect();
    write_frame(&mut stream, &hello(API_VERSION)).unwrap();
    write_frame(
        &mut stream,
        &json!({"type": "events.subscribe", "apps": ["claude-code"]}),
    )
    .unwrap();
    let subscribed: DaemonMessage = read_frame(&mut stream).unwrap();
    let DaemonMessage::Result {
        result: Outcome::Subscribed { accounts, .. },
    } = subscribed
    else {
        panic!("expected the subscription, got {subscribed:?}");
    };
    assert_eq!(accounts.apps.len(), 1);

    assert!(machine.run("claude-code use work").succeeded());

    // A reading that stops counting as recent changes the entry too, so one may come first.
    let mut event = || match read_frame(&mut stream).unwrap() {
        DaemonMessage::Event(envelope) => envelope,
        other => panic!("expected an event, got {other:?}"),
    };
    let switched = std::iter::repeat_with(&mut event)
        .find(|envelope| matches!(envelope.event, Event::Switched { .. }))
        .unwrap();
    let changed = event();
    assert!(
        matches!(
            &switched.event,
            Event::Switched { to, trigger: SwitchTrigger::Command, .. } if to.name == "work"
        ),
        "{switched:?}"
    );
    assert!(
        matches!(&changed.event, Event::AppChanged { entry } if entry.app == App::ClaudeCode),
        "{changed:?}"
    );
    assert_eq!(changed.seq, switched.seq + 1);
}

#[test]
fn a_request_kind_the_daemon_does_not_know_is_an_unknown_request() {
    let machine = Machine::new();
    assert!(machine.run("auto").succeeded());
    assert_eq!(
        error_for(&machine, &json!({"type": "accounts.merge"})),
        (ErrorCode::UnknownRequest, None)
    );
}

#[test]
fn a_known_request_that_does_not_parse_is_a_bad_request_naming_the_field() {
    let machine = Machine::new();
    assert!(machine.run("auto").succeeded());
    let field = |field: &str| {
        Some(ErrorDetails::BadRequest {
            field: field.to_owned(),
        })
    };
    assert_eq!(
        error_for(&machine, &json!({"type": "accounts.next"})),
        (ErrorCode::BadRequest, field("app"))
    );
    assert_eq!(
        error_for(&machine, &json!({"type": "accounts.list", "refresh": "yes"})),
        (ErrorCode::BadRequest, field("refresh"))
    );
    assert_eq!(
        error_for(&machine, &json!({"app": "codex"})),
        (ErrorCode::BadRequest, field("type"))
    );
}

#[test]
fn a_client_of_another_api_version_gets_the_daemons_version_and_the_connection_closes() {
    let machine = Machine::new();
    assert!(machine.run("auto").succeeded());
    let (stream_hello, answer) = exchange(&machine, &hello(API_VERSION + 1), &json!({"type": "settings.get"}));
    assert!(matches!(stream_hello, DaemonMessage::Hello(_)));
    let Some(DaemonMessage::Error { error }) = answer else {
        panic!("expected an error, got {answer:?}");
    };
    assert_eq!(error.code, ErrorCode::UnsupportedVersion);
    assert_eq!(
        error.details,
        Some(ErrorDetails::UnsupportedVersion {
            api_version: API_VERSION
        })
    );
}

#[test]
fn a_message_that_is_not_a_json_object_closes_the_connection() {
    let machine = Machine::new();
    assert!(machine.run("auto").succeeded());
    let (mut stream, _) = machine.connect();
    write_frame(&mut stream, &hello(API_VERSION)).unwrap();
    write_frame(&mut stream, &json!(["accounts.list"])).unwrap();
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).unwrap();
    assert_eq!(rest, b"", "nothing is answered");
    assert!(machine.log_shows("daemon: a client sent a message that isn't a JSON object"));
}

#[test]
fn a_client_that_sends_no_request_is_disconnected_after_10_seconds() {
    let machine = Machine::new();
    assert!(machine.run("auto").succeeded());
    let (mut stream, _) = machine.connect();
    stream.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
    let started = Instant::now();
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).unwrap();
    assert!(started.elapsed() >= Duration::from_secs(9), "{:?}", started.elapsed());
    assert!(machine.log_shows("daemon: a client sent no request"));
}

#[test]
fn a_request_is_answered_on_a_connection_that_sends_its_hello_and_request_together() {
    let machine = Machine::new();
    assert!(machine.run("auto").succeeded());
    let mut stream = UnixStream::connect(machine.socket()).unwrap();
    let mut opening = hotswap_protocol::frame::encode(&hello(API_VERSION)).unwrap();
    opening.extend(hotswap_protocol::frame::encode(&json!({"type": "settings.get"})).unwrap());
    stream.write_all(&opening).unwrap();
    assert!(matches!(read_frame(&mut stream).unwrap(), DaemonMessage::Hello(_)));
    assert!(matches!(
        read_frame(&mut stream).unwrap(),
        DaemonMessage::Result {
            result: Outcome::Settings { .. }
        }
    ));
}

#[test]
fn a_host_reports_a_turn_end_and_gets_progress_then_the_verdict() {
    let machine = Machine::new();
    machine.set_debug("settle_seconds", json!(1));
    machine.claude_code_signs_in(Account("work"));
    assert!(machine.run("list").succeeded());
    machine.claude_code_signs_in(Account("personal"));
    machine.services.set_usage(Account("personal"), 100.0, 20.0);
    // With auto-swap on, the list's own reading of the out account would switch before the limit does.
    assert!(machine.run("auto off").succeeded());
    assert!(machine.run("list").succeeded());
    assert!(machine.run("auto on").succeeded());
    let (mut stream, _) = machine.connect();
    let turn = json!({
        "type": "session.turn_ended",
        "app": "claude-code",
        "session": {"id": "host-session"},
        "outcome": "usage_limit",
    });

    write_frame(&mut stream, &hello(API_VERSION)).unwrap();
    write_frame(&mut stream, &turn).unwrap();
    let progress: DaemonMessage = read_frame(&mut stream).unwrap();
    let verdict: DaemonMessage = read_frame(&mut stream).unwrap();

    assert!(
        matches!(
            progress,
            DaemonMessage::Progress {
                progress: Progress::Settling { .. }
            }
        ),
        "{progress:?}"
    );
    let DaemonMessage::Result {
        result:
            Outcome::Continue {
                message,
                account,
                switched,
                restart,
            },
    } = verdict
    else {
        panic!("expected a continue verdict, got {verdict:?}");
    };
    assert!(message.contains("Your current account, work, has usage available."));
    assert_eq!(account.name, "work");
    assert!(switched);
    assert!(!restart);
    assert_eq!(machine.claude_code_active().as_deref(), Some("work"));
}

#[test]
fn a_host_signs_in_by_running_the_step_the_daemon_names_itself() {
    let machine = Machine::new();
    assert!(machine.run("list").succeeded());
    machine.codex_login_waits_for(Account("work"));
    let ask = |request: Value| match exchange(&machine, &hello(API_VERSION), &request).1 {
        Some(DaemonMessage::Result { result }) => result,
        other => panic!("expected a result, got {other:?}"),
    };

    let started = ask(json!({"type": "sign_in.begin", "app": "codex"}));
    let Outcome::SignInStarted {
        sign_in,
        step: SignInStep::Run(command),
        ..
    } = started
    else {
        panic!("expected a command to run, got {started:?}");
    };
    assert_eq!(command.program, "codex");
    assert_eq!(command.args, ["login"]);
    // The host can run its own copy even when the daemon has a configured executable.
    let ran = machine
        .program(&command.program)
        .args(&command.args)
        .envs(&command.add_env)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(ran.success());
    let finished = ask(json!({"type": "sign_in.finish", "sign_in": sign_in}));

    assert!(
        matches!(&finished, Outcome::SignedIn { account, new_account: true, .. } if account.name == "work"),
        "{finished:?}"
    );
    assert_eq!(machine.codex_active().as_deref(), Some("work"));
    assert!(!machine.hotswap_home().join("sign-in").exists());
}

#[test]
fn a_host_can_begin_and_cancel_a_codex_sign_in_without_an_installed_cli() {
    let machine = Machine::new();
    machine.uninstall_codex();
    assert!(machine.run("list").succeeded());
    let request = json!({"type": "sign_in.begin", "app": "codex"});
    let Some(DaemonMessage::Result {
        result:
            Outcome::SignInStarted {
                sign_in,
                step: SignInStep::Run(command),
                ..
            },
    }) = exchange(&machine, &hello(API_VERSION), &request).1
    else {
        panic!("expected a sign-in command");
    };
    assert_eq!(command.program, "codex");
    assert_eq!(command.args, ["login"]);
    let home = std::path::Path::new(&command.add_env["CODEX_HOME"]);
    assert!(home.starts_with(machine.hotswap_home().join("sign-in")));
    assert!(home.join("config.toml").is_file());

    let cancel = json!({"type": "sign_in.cancel", "sign_in": sign_in});
    assert!(matches!(
        exchange(&machine, &hello(API_VERSION), &cancel).1,
        Some(DaemonMessage::Result {
            result: Outcome::SignInCancelled
        })
    ));
    assert!(!home.exists());
}

#[test]
fn a_daemon_that_lacks_a_request_the_command_sends_is_reported_with_how_to_fix_it() {
    let machine = Machine::new();
    let old_daemon = fake_daemon(&machine, API_VERSION, vec![String::from("settings.get")]);
    let run = machine.run("list");
    assert_eq!(run.code, Some(1));
    assert_eq!(
        run.stderr,
        "hotswap: the daemon is a different hotswap version; restart it with hotswap install\n"
    );
    old_daemon.join().unwrap();
}

#[test]
fn a_reset_of_a_kind_is_not_sent_to_a_daemon_that_would_ignore_the_kind() {
    let machine = Machine::new();
    // Every request kind, but not the reset's later `kind` field: such a daemon would spend another reset.
    let capabilities = Request::KINDS.iter().map(|kind| (*kind).to_owned()).collect();
    let old_daemon = fake_daemon(&machine, API_VERSION, capabilities);
    let run = machine.run("reset work weekly");
    assert_eq!(run.code, Some(1));
    assert_eq!(
        run.stderr,
        "hotswap: the daemon is a different hotswap version; restart it with hotswap install\n"
    );
    let received = old_daemon.join().unwrap();
    let types: Vec<_> = received.iter().map(|message| &message["type"]).collect();
    assert_eq!(types, ["hello"], "{received:?}");
}

#[test]
fn list_json_prints_the_accounts_snapshot() {
    let machine = Machine::new();
    machine.claude_code_signs_in(Account("work"));
    machine.services.set_usage(Account("work"), 51.0, 20.0);

    let run = machine.run("list --json");

    assert!(run.succeeded(), "{run:?}");
    let snapshot: Value = serde_json::from_str(&run.stdout).unwrap();
    let accounts: Accounts = serde_json::from_value(snapshot.clone()).unwrap();
    let apps: Vec<App> = accounts.apps.iter().map(|entry| entry.app).collect();
    assert_eq!(apps, [App::ClaudeCode, App::ClaudeDesktop, App::Codex]);
    let work = &accounts.apps[0].accounts[0];
    assert_eq!(work.name, "work");
    let Usage::Known(usage) = &work.usage else {
        panic!("expected a reading, got {:?}", work.usage);
    };
    assert_eq!(usage.windows[0].used_percent, 51.0);
    // Every field is written, `null` for no value.
    assert_eq!(snapshot["apps"][2]["last_switch"], Value::Null);
    assert_eq!(snapshot["apps"][0]["accounts"][0]["usage"]["source"], "fresh");
}

#[test]
fn api_endpoint_says_where_the_daemon_listens_and_starts_it_when_asked() {
    let machine = Machine::new();
    let endpoint = || -> Value { serde_json::from_str(&machine.run("api endpoint").stdout).unwrap() };
    let socket = machine.socket().display().to_string();

    assert_eq!(
        endpoint(),
        json!({"endpoint": {"type": "unix", "path": socket}, "running": false, "owner_checked": true, "service": "not_installed"})
    );
    assert_eq!(machine.daemon_starts(), 0);

    let started = machine.run("api endpoint --start");
    assert!(started.succeeded(), "{started:?}");
    assert_eq!(started.stdout.lines().count(), 1);
    let started: Value = serde_json::from_str(&started.stdout).unwrap();
    assert_eq!(started["running"], true);
    assert_eq!(endpoint()["running"], true);
    assert_eq!(machine.daemon_starts(), 1);
}

/// Writes the unit files by hand, since installing one would reach the real service manager.
#[cfg(target_os = "linux")]
#[test]
fn api_endpoint_counts_the_service_as_installed_only_when_it_runs_this_homes_daemon() {
    let machine = Machine::new();
    let service =
        || -> Value { serde_json::from_str::<Value>(&machine.run("api endpoint").stdout).unwrap()["service"].clone() };
    let unit = machine.home().join(".config/systemd/user/hotswap.service");
    std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
    let daemon = "[Service]\nExecStart=\"/x/hotswap\" daemon\n";

    std::fs::write(&unit, daemon).unwrap();
    assert_eq!(service(), "not_installed", "the default home's unit");
    let other = machine.root().join("other home");
    std::fs::write(
        &unit,
        format!("{daemon}Environment=\"HOTSWAP_HOME={}\"\n", other.display()),
    )
    .unwrap();
    assert_eq!(service(), "not_installed", "another moved home's unit");
    let own = machine.hotswap_home();
    std::fs::write(
        &unit,
        format!("{daemon}Environment=\"HOTSWAP_HOME={}\"\n", own.display()),
    )
    .unwrap();
    assert_eq!(service(), "installed", "this home's unit");
}
