//! Names, removing logins, settings, the accounts snapshot, and the daemon's lifetime.

use std::rc::Rc;

use hotswap_core::model::{App, Service};
use hotswap_engine::ports::{Ports, StoreFile};
use hotswap_engine::state::load_settings;
use hotswap_engine::{Engine, Event, Inbox, Responder};
use hotswap_protocol::accounts::{self as api, ActiveAccount, Usage};
use hotswap_protocol::error::ErrorCode;
use hotswap_protocol::reply::{DaemonMessage, Outcome};
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::{AutoSwapSetting, EarlySwitch, SettingsView};
use hotswap_sandbox::{FakePorts, Reply, Scenario, World, by_name, entry, key, stop_failure};

use crate::{mins, out_until, refusal, wake};

fn settings(reply: Reply) -> SettingsView {
    match reply {
        Ok(Outcome::Settings { settings }) => settings,
        other => panic!("expected the settings, got {other:?}"),
    }
}

fn rename(app: App, old: &str, new: &str) -> Request {
    Request::AccountsRename {
        app: app.into(),
        account: by_name(old),
        new_name: new.to_owned(),
        environment: None,
    }
}

fn remove(app: App, account: &str) -> Request {
    Request::AccountsRemove {
        app: app.into(),
        account: by_name(account),
        environment: None,
    }
}

fn set_auto_swap(app: Option<App>, value: AutoSwapSetting) -> Request {
    Request::SettingsSetAutoSwap {
        app: app.map(api::App::from),
        value,
    }
}

fn set_early_switch(early_switch: EarlySwitch) -> Request {
    Request::SettingsSetDebug {
        log: None,
        early_switch: Some(early_switch),
    }
}

#[tokio::test]
async fn rename_keeps_the_usage_reading_and_signed_out_mark() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.revoke(Service::Anthropic, "work");
    s.list(None).await;
    let before = s.engine().state().accounts[0].logins.clone();

    let reply = s.request(rename(App::ClaudeCode, "work", "job")).await;

    assert!(
        matches!(reply, Ok(Outcome::Renamed { ref old_name, ref account, .. }) if old_name == "work" && account.name == "job"),
        "{reply:?}"
    );
    let after = &s.engine().state().accounts[0];
    assert_eq!(after.account.name.as_str(), "job");
    assert_eq!(after.logins, before);
    assert!(after.logins[&App::ClaudeCode].meta.signed_out.is_some());
}

#[tokio::test]
async fn rename_changes_the_name_for_both_claude_apps() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    s.sign_in(App::ClaudeDesktop, "work").await;
    s.request(rename(App::ClaudeDesktop, "work", "job")).await.unwrap();
    let reply = s.use_account(App::ClaudeCode, "job").await;
    assert!(matches!(reply, Ok(Outcome::AlreadyOn { .. })), "{reply:?}");
}

#[tokio::test]
async fn rename_refuses_a_name_already_taken() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let reply = s.request(rename(App::ClaudeCode, "work", "personal")).await;
    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::NameTaken)
    );
    assert_eq!(refusal(reply), "there's already an account named personal");
}

#[tokio::test]
async fn rename_refuses_list_which_reset_list_keeps() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let reply = s.request(rename(App::ClaudeCode, "work", "list")).await;
    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::NameTaken)
    );
    assert_eq!(refusal(reply), "list can't be an account's name; pick another");
}

#[tokio::test]
async fn a_login_whose_name_would_be_list_is_saved_as_list2() {
    let mut s = Scenario::new();
    s.world.add_account(Service::Anthropic, "list");
    s.sign_in(App::ClaudeCode, "list").await;
    let accounts = s.list(None).await;
    assert_eq!(entry(&accounts, App::ClaudeCode, "list2").name, "list2");
}

#[tokio::test]
async fn remove_refuses_the_active_login() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let reply = s.request(remove(App::ClaudeCode, "personal")).await;
    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::ActiveLogin)
    );
    assert_eq!(
        refusal(reply),
        "claude-code: personal is in use; switch away first with hotswap claude-code next"
    );
    assert!(s.world.saved_login(App::ClaudeCode, "personal").is_some());
}

#[tokio::test]
async fn remove_forgets_one_apps_login_and_the_account_once_none_is_left() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.sign_in(App::ClaudeDesktop, "work").await;
    s.sign_in(App::ClaudeDesktop, "personal").await;

    let reply = s.request(remove(App::ClaudeCode, "work")).await;
    assert!(
        matches!(reply, Ok(Outcome::Removed { ref account, .. }) if account.name == "work" && account.key == key(Service::Anthropic, "work").as_str()),
        "{reply:?}"
    );
    assert!(s.world.saved_login(App::ClaudeCode, "work").is_none());
    assert_eq!(s.engine().state().accounts.len(), 2);

    s.request(remove(App::ClaudeDesktop, "work")).await.unwrap();
    let names: Vec<&str> = s
        .engine()
        .state()
        .accounts
        .iter()
        .map(|saved| saved.account.name.as_str())
        .collect();
    assert_eq!(names, ["personal"]);
}

#[tokio::test]
async fn auto_swap_settings_are_saved_and_survive_a_restart() {
    let mut s = Scenario::new();
    s.request(set_auto_swap(None, AutoSwapSetting::Off)).await.unwrap();
    let view = settings(s.request(set_auto_swap(Some(App::Codex), AutoSwapSetting::On)).await);
    assert!(!view.auto_swap.default);
    let apps: Vec<(api::App, bool, bool)> = view
        .auto_swap
        .apps
        .iter()
        .map(|app| (app.app, app.on, app.follows_default))
        .collect();
    assert_eq!(
        apps,
        [(api::App::ClaudeCode, false, true), (api::App::Codex, true, false)]
    );
    assert!(s.world.file(StoreFile::Settings).is_some());

    let mut s = s.restart();
    assert!(!s.engine().settings().auto_swap(App::ClaudeCode));
    assert!(s.engine().settings().auto_swap(App::Codex));

    s.request(set_auto_swap(Some(App::Codex), AutoSwapSetting::Default))
        .await
        .unwrap();
    assert!(!s.engine().settings().auto_swap(App::Codex));
}

#[test]
fn start_up_uses_the_settings_already_read_and_still_loads_saved_state() {
    let world = Rc::new(World::new());
    world.write_file(StoreFile::Settings, br#"{"debug": {"early_switch": 70}}"#);
    let ports = FakePorts::new(&world);
    let settings = load_settings(ports.store()).unwrap();
    world.write_file(StoreFile::Settings, b"{");
    world.write_file(
        StoreFile::State,
        br#"{"version": 1, "continued_threads": {"thread": "2026-11-07T12:00:00Z"}}"#,
    );

    let engine = Engine::load_with(ports, settings.clone()).unwrap();

    assert_eq!(engine.settings(), &settings);
    assert!(engine.state().continued_threads.contains_key("thread"));
}

#[tokio::test]
async fn a_settings_change_that_cant_be_saved_fails_and_changes_nothing() {
    let mut s = Scenario::new();
    s.world.fail_store_writes();

    let reply = s.request(set_auto_swap(None, AutoSwapSetting::Off)).await;

    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::Internal)
    );
    assert_eq!(refusal(reply), "couldn't save the settings");
    assert!(s.engine().settings().auto_swap(App::ClaudeCode));
    assert!(s.logged_text("couldn't save the settings: the disk is full"));
    let s = s.restart();
    assert!(s.engine().settings().auto_swap(App::ClaudeCode));
}

#[tokio::test]
async fn a_rename_that_cant_be_saved_fails_and_keeps_the_old_name() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.fail_store_writes();

    let reply = s.request(rename(App::ClaudeCode, "work", "job")).await;

    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::Internal)
    );
    assert_eq!(refusal(reply), "couldn't save the state");
    assert_eq!(s.engine().state().accounts[0].account.name.as_str(), "work");
    let s = s.restart();
    assert_eq!(s.engine().state().accounts[0].account.name.as_str(), "work");
}

#[tokio::test]
async fn turning_off_auto_swap_for_an_app_keeps_its_wait_when_the_save_fails() {
    let app = App::ClaudeCode;
    let mut s = Scenario::two(app).await;
    out_until(&s, Service::Anthropic, "personal", mins(180));
    out_until(&s, Service::Anthropic, "work", mins(60));
    let mut hook = s.start_hook(stop_failure("s1")).await;
    assert_eq!(hook.verdict(), None);
    let saved = s.world.file(StoreFile::Settings);
    s.world.fail_store_writes();

    let reply = s.request(set_auto_swap(Some(app), AutoSwapSetting::Off)).await;

    assert_eq!(reply.unwrap_err().code, ErrorCode::Internal);
    assert!(s.engine().settings().auto_swap(app));
    assert_eq!(s.world.file(StoreFile::Settings), saved);
    assert_eq!(hook.verdict(), None, "the failed setting must leave the hook waiting");
    s.advance(mins(63)).await;
    assert_eq!(hook.verdict(), Some(wake("work")));
}

#[tokio::test]
async fn debug_changes_are_undone_together_when_the_settings_cant_be_saved() {
    let mut s = Scenario::new();
    let before = settings(s.request(Request::SettingsGet).await);
    s.world.fail_store_writes();

    let reply = s
        .request(Request::SettingsSetDebug {
            log: Some(true),
            early_switch: Some(EarlySwitch::Off),
        })
        .await;

    assert_eq!(reply.unwrap_err().code, ErrorCode::Internal);
    assert_eq!(settings(s.request(Request::SettingsGet).await), before);
    assert_eq!(settings(s.restart().request(Request::SettingsGet).await), before);
}

#[tokio::test]
async fn a_successful_remove_doesnt_leave_the_account_listed_after_restart() {
    let mut s = Scenario::two(App::Codex).await;
    assert!(s.world.saved_login(App::Codex, "work").is_some());
    s.world.fail_store_writes();

    let reply = s.request(remove(App::Codex, "work")).await;
    if matches!(reply, Ok(Outcome::Removed { .. })) {
        assert!(s.world.saved_login(App::Codex, "work").is_none());
        assert!(
            s.restart()
                .engine()
                .state()
                .accounts
                .iter()
                .all(|saved| saved.account.name.as_str() != "work"),
            "a successful removal left a saved account with no login in the vault"
        );
    } else {
        assert_eq!(reply.unwrap_err().code, ErrorCode::Internal);
    }
}

#[tokio::test]
async fn a_remove_whose_login_cant_be_deleted_fails_and_keeps_the_account() {
    let mut s = Scenario::two(App::Codex).await;
    s.world.fail_vault_writes();

    let reply = s.request(remove(App::Codex, "work")).await;

    assert_eq!(refusal(reply), "couldn't remove the saved login");
    assert!(s.world.saved_login(App::Codex, "work").is_some());
    let s = s.restart();
    assert!(
        s.engine()
            .state()
            .accounts
            .iter()
            .any(|saved| saved.account.name.as_str() == "work")
    );
}

#[tokio::test]
async fn the_desktop_app_has_no_auto_swap_setting() {
    let mut s = Scenario::new();
    let reply = s
        .request(set_auto_swap(Some(App::ClaudeDesktop), AutoSwapSetting::On))
        .await;
    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::NotSupported)
    );
    assert_eq!(
        refusal(reply),
        "claude-desktop has no auto-swap; switch it by hand with hotswap claude-desktop next"
    );
}

#[tokio::test]
async fn debug_logging_adds_lines_showing_how_usage_was_read() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    let view = settings(
        s.request(Request::SettingsSetDebug {
            log: Some(true),
            early_switch: None,
        })
        .await,
    );
    assert!(view.debug.log);
    s.list(None).await;
    s.list(None).await;
    let lines = s.world.log_lines();
    for read in ["fresh", "reused"] {
        let line = format!(" debug claude-code: usage for work: {read} (5h 10%, 7d 20%)");
        assert!(lines.iter().any(|logged| logged.ends_with(&line)), "{line}");
    }
}

#[tokio::test]
async fn log_lines_start_with_a_local_timestamp() {
    let s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    assert_eq!(s.world.log_lines()[0], "2026-11-07 12:00:01 claude-code: saved work");
}

#[tokio::test]
async fn state_survives_a_restart() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.revoke(Service::Anthropic, "work");
    s.list(None).await;
    let before = s.engine().state().clone();
    let s = s.restart();
    assert_eq!(s.engine().state(), &before);
}

#[tokio::test]
async fn state_json_holds_no_tokens() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.list(None).await;
    let state = String::from_utf8(s.world.file(StoreFile::State).unwrap()).unwrap();
    assert!(state.contains("\"version\": 2"));
    assert!(!state.contains("access-"));
    assert!(!state.contains("refresh-"));
}

#[tokio::test]
async fn the_snapshot_has_an_entry_for_each_app_with_its_accounts() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    let accounts = s.list(None).await;
    let apps: Vec<api::App> = accounts.apps.iter().map(|entry| entry.app).collect();
    assert_eq!(apps, [api::App::ClaudeCode, api::App::ClaudeDesktop, api::App::Codex]);

    let [code, desktop, codex] = &accounts.apps[..] else {
        panic!("expected three apps");
    };
    assert_eq!(code.service, api::Service::Anthropic);
    assert_eq!(
        code.auto_swap,
        Some(api::AutoSwap {
            on: true,
            follows_default: true
        })
    );
    assert!(matches!(&code.active, ActiveAccount::Saved(account) if account.name == "work"));
    let work = &code.accounts[0];
    assert_eq!(work.key, key(Service::Anthropic, "work").as_str());
    assert!(work.in_use);
    assert_eq!(work.email.as_deref(), Some("work@example.com"));
    assert!(matches!(work.usage, Usage::Known(_)));

    assert_eq!(desktop.auto_swap, None);
    assert_eq!(desktop.active, ActiveAccount::None);
    assert_eq!(desktop.accounts, []);
    assert_eq!(codex.service, api::Service::OpenAi);
    assert_eq!(codex.active, ActiveAccount::None);
    assert_eq!(codex.accounts, []);
}

#[tokio::test]
async fn the_daemon_loop_answers_requests_and_replies_that_wait_on_a_timer() {
    let world = Rc::new(World::new());
    for handle in ["work", "personal"] {
        world.add_account(Service::Anthropic, handle);
    }
    world.set_used(Service::Anthropic, "personal", 100.0, 10.0);
    // The fake clock jumps to the next timer whenever the loop sleeps, and a renewal weeks away would carry
    // the test there between its requests.
    world.hide_refresh_expiry();
    let engine = Engine::load(FakePorts::new(&world)).unwrap();
    let (events, receiver) = hotswap_engine::channel();
    // No stop comes; dropping every sender ends the loop.
    let (_, stops) = Inbox::new(events.clone());

    let client = async move {
        // The answer, after any progress.
        let ask = async |request| {
            let (responder, mut messages) = Responder::new();
            events.send(Event::Request { request, responder }).unwrap();
            loop {
                match messages.recv().await.unwrap() {
                    DaemonMessage::Progress { .. } => {}
                    answer => return answer,
                }
            }
        };
        // A list saves the login it finds active.
        for handle in ["work", "personal"] {
            world.sign_in(App::ClaudeCode, handle);
            ask(Request::AccountsList {
                apps: None,
                refresh: false,
                environment: None,
            })
            .await;
        }
        // personal is out, so hotswap switches to work, and holds the wake until running sessions use it.
        let first = ask(Request::SessionTurnEnded(stop_failure("s1"))).await;
        let second = ask(Request::SettingsGet).await;
        drop(events);
        (first, second)
    };
    let ((first, second), ()) = tokio::join!(client, engine.run(receiver, stops));

    assert!(
        matches!(
            &first,
            DaemonMessage::Result {
                result: Outcome::Continue { account, .. }
            } if account.name == "work"
        ),
        "{first:?}"
    );
    assert!(matches!(
        second,
        DaemonMessage::Result {
            result: Outcome::Settings { .. }
        }
    ));
}

#[tokio::test]
async fn a_shutdown_request_is_answered_and_then_stops_the_loop() {
    let world = Rc::new(World::new());
    let engine = Engine::load(FakePorts::new(&world)).unwrap();
    let (events, receiver) = hotswap_engine::channel();
    let (responder, mut answer) = Responder::new();
    events
        .send(Event::Request {
            request: Request::DaemonShutdown,
            responder,
        })
        .unwrap();

    let (_, stops) = Inbox::new(events.clone());

    // The sender stays open, so only the request can end the loop.
    engine.run(receiver, stops).await;

    assert!(matches!(
        answer.recv().await.unwrap(),
        DaemonMessage::Result {
            result: Outcome::ShuttingDown
        }
    ));
    drop(events);
}

#[tokio::test]
async fn the_early_switch_override_is_set_saved_and_removed() {
    let mut s = Scenario::new();
    let view = settings(s.request(set_early_switch(EarlySwitch::Percent { percent: 70 })).await);
    assert_eq!(view.debug.early_switch, EarlySwitch::Percent { percent: 70 });
    assert!(view.debug.overrides);
    let mut s = s.restart();
    assert_eq!(s.engine().settings().early_switch(), Some(70));

    let view = settings(s.request(set_early_switch(EarlySwitch::Default)).await);

    assert_eq!(view.debug.early_switch, EarlySwitch::Default);
    assert_eq!(s.engine().settings().debug.early_switch, None);
}

#[tokio::test]
async fn an_early_switch_outside_fifty_to_ninety_nine_is_refused_and_changes_nothing() {
    let mut s = Scenario::new();
    let reply = s
        .request(Request::SettingsSetDebug {
            log: Some(true),
            early_switch: Some(EarlySwitch::Percent { percent: 40 }),
        })
        .await;
    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::InvalidSetting)
    );
    assert_eq!(
        refusal(reply),
        "debug.early_switch must be from 50 to 99, or \"off\", not 40"
    );
    assert_eq!(s.engine().settings().debug.early_switch, None);
    assert!(!s.engine().settings().debug.log, "nothing changed");
}
