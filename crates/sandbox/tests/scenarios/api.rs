//! The API's boundary in the engine: naming accounts by key or by name, requests it refuses before any
//! handler runs, and the codes its errors carry.

use hotswap_core::model::{App, Service};
use hotswap_protocol::accounts as api;
use hotswap_protocol::error::{ErrorCode, ErrorDetails};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::{AccountRef, Request};
use hotswap_protocol::session::{TurnEnded, TurnOutcome};
use hotswap_protocol::settings::{AutoSwapSetting, EarlySwitch};
use hotswap_sandbox::{Reply, Scenario, by_name, key, stop};

use crate::switched_to;

fn by_key(service: Service, handle: &str) -> AccountRef {
    AccountRef::Key(key(service, handle).to_string())
}

fn use_account(app: App, account: AccountRef) -> Request {
    Request::AccountsUse {
        app: app.into(),
        account,
        environment: None,
    }
}

/// The error's code, and the field a `bad_request` names.
fn rejected(reply: Reply) -> (ErrorCode, Option<String>) {
    match reply {
        Err(error) => {
            let field = match error.details {
                Some(ErrorDetails::BadRequest { field }) => Some(field),
                _ => None,
            };
            (error.code, field)
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

#[tokio::test]
async fn an_account_named_by_its_key_is_switched_to() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let reply = s
        .request(use_account(App::ClaudeCode, by_key(Service::Anthropic, "work")))
        .await;
    assert_eq!(switched_to(&reply), "work");
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("work"));
}

#[tokio::test]
async fn a_key_keeps_naming_the_same_account_after_a_rename() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let work = by_key(Service::Anthropic, "work");
    // Another client renames the account between this client's list and its request.
    s.request(Request::AccountsRename {
        app: App::ClaudeCode.into(),
        account: by_name("work"),
        new_name: String::from("job"),
        environment: None,
    })
    .await
    .unwrap();
    s.request(Request::AccountsRename {
        app: App::ClaudeCode.into(),
        account: by_name("personal"),
        new_name: String::from("work"),
        environment: None,
    })
    .await
    .unwrap();

    let reply = s.request(use_account(App::ClaudeCode, work)).await;

    assert_eq!(switched_to(&reply), "job");
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("work"));
}

#[tokio::test]
async fn a_key_must_be_one_of_the_apps_saved_logins() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let unknown = s
        .request(use_account(App::ClaudeCode, AccountRef::Key(String::from("nobody"))))
        .await;
    assert_eq!(
        unknown.as_ref().err().map(|error| error.message.as_str()),
        Some("claude-code: no saved account has the key nobody")
    );
    assert_eq!(rejected(unknown), (ErrorCode::NoSuchAccount, None));

    // A Claude Code login's key names no desktop login until the desktop app saves one.
    let elsewhere = s
        .request(use_account(App::ClaudeDesktop, by_key(Service::Anthropic, "work")))
        .await;
    assert_eq!(rejected(elsewhere), (ErrorCode::NoSuchAccount, None));
}

#[tokio::test]
async fn a_name_that_no_account_could_have_is_a_bad_request() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let reply = s
        .request(use_account(App::ClaudeCode, AccountRef::Name(String::from("a b"))))
        .await;
    assert_eq!(rejected(reply), (ErrorCode::BadRequest, Some(String::from("name"))));
    let rename = Request::AccountsRename {
        app: App::ClaudeCode.into(),
        account: by_name("work"),
        new_name: String::from("a/b"),
        environment: None,
    };
    assert_eq!(
        rejected(s.request(rename).await),
        (ErrorCode::BadRequest, Some(String::from("new_name")))
    );
    assert_eq!(s.engine().state().accounts[0].account.name.as_str(), "work");
}

#[tokio::test]
async fn an_app_this_daemon_does_not_know_is_a_bad_request() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    let next = Request::AccountsNext {
        app: api::App::Other,
        environment: None,
    };
    assert_eq!(
        rejected(s.request(next).await),
        (ErrorCode::BadRequest, Some(String::from("app")))
    );
    let list = Request::AccountsList {
        apps: Some(vec![api::App::Codex, api::App::Other]),
        refresh: false,
        environment: None,
    };
    assert_eq!(
        rejected(s.request(list).await),
        (ErrorCode::BadRequest, Some(String::from("apps")))
    );
    let subscribe = Request::EventsSubscribe {
        apps: Some(vec![api::App::Other]),
        environment: None,
    };
    assert_eq!(
        rejected(s.request(subscribe).await),
        (ErrorCode::BadRequest, Some(String::from("apps")))
    );
    let turn = TurnEnded {
        app: api::App::Other,
        ..stop("s1")
    };
    assert_eq!(
        rejected(s.request(Request::SessionTurnEnded(turn)).await),
        (ErrorCode::BadRequest, Some(String::from("app")))
    );
}

#[tokio::test]
async fn only_an_app_can_follow_the_auto_swap_default() {
    let mut s = Scenario::new();
    let reply = s
        .request(Request::SettingsSetAutoSwap {
            app: None,
            value: AutoSwapSetting::Default,
        })
        .await;
    assert_eq!(rejected(reply), (ErrorCode::BadRequest, Some(String::from("value"))));
    assert!(s.engine().settings().auto_swap);
}

#[tokio::test]
async fn an_early_switch_kind_this_daemon_does_not_know_is_a_bad_request() {
    let mut s = Scenario::new();
    let reply = s
        .request(Request::SettingsSetDebug {
            log: Some(true),
            early_switch: Some(EarlySwitch::Other),
        })
        .await;
    assert_eq!(
        rejected(reply),
        (ErrorCode::BadRequest, Some(String::from("early_switch")))
    );
    assert!(!s.engine().settings().debug.log, "nothing changed");
}

#[tokio::test]
async fn finishing_or_cancelling_a_sign_in_no_one_began_is_refused() {
    let mut s = Scenario::new();
    for request in [
        Request::SignInFinish {
            sign_in: String::from("si-nope"),
        },
        Request::SignInCancel {
            sign_in: String::from("si-nope"),
        },
    ] {
        assert_eq!(rejected(s.request(request).await), (ErrorCode::NoSuchSignIn, None));
    }
}

#[tokio::test]
async fn a_wake_continues_on_the_active_account_and_says_whether_it_switched() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.set_used(Service::Anthropic, "personal", 100.0, 10.0);

    let reply = s
        .request(Request::SessionTurnEnded(TurnEnded {
            outcome: TurnOutcome::UsageLimit,
            ..stop("s1")
        }))
        .await;

    let Ok(Outcome::Continue {
        message,
        account,
        switched,
        restart,
    }) = reply
    else {
        panic!("expected a wake, got {reply:?}");
    };
    assert!(message.starts_with("[hotswap] A usage limit may have interrupted your last turn."));
    assert_eq!(account.key, key(Service::Anthropic, "work").as_str());
    assert_eq!(account.name, "work");
    assert!(switched);
    assert!(!restart);
}

#[tokio::test]
async fn a_shutdown_is_answered_shutting_down() {
    let mut s = Scenario::new();
    assert_eq!(s.request(Request::DaemonShutdown).await, Ok(Outcome::ShuttingDown));
}

#[tokio::test]
async fn the_run_id_names_this_run_of_the_engine() {
    let s = Scenario::new();
    let first = s.engine().run_id().to_owned();
    assert_eq!(first.len(), 16);
    s.world.set_now(s.world.now() + jiff::SignedDuration::from_secs(1));
    let s = s.restart();
    assert_ne!(s.engine().run_id(), first);
}
