//! Switching with `use` and `next`, and what a switch does to each app.

use hotswap_core::model::{App, Service};
use hotswap_protocol::accounts::{self as api, Usage, WarningCode};
use hotswap_protocol::error::{ErrorCode, ErrorDetails};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_sandbox::{Action, Scenario, World, by_name};
use jiff::SignedDuration;

use crate::{refusal, switched_to};

#[tokio::test]
async fn use_makes_the_saved_login_active_and_names_its_email() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let reply = s.use_account(App::ClaudeCode, "work").await;
    let Ok(Outcome::Switched {
        app,
        from,
        account,
        warnings,
    }) = reply
    else {
        panic!("expected a switch, got {reply:?}");
    };
    assert_eq!(app, api::App::ClaudeCode);
    assert_eq!(from.map(|from| from.name).as_deref(), Some("personal"));
    assert_eq!(account.name, "work");
    assert!(account.in_use);
    assert_eq!(account.email.as_deref(), Some("work@example.com"));
    assert_eq!(warnings, []);
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("work"));
}

#[tokio::test]
async fn a_switch_message_includes_a_recent_reading() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.set_used(Service::Anthropic, "work", 18.0, 40.0);
    s.list(None).await;
    let Ok(Outcome::Switched { account, .. }) = s.use_account(App::ClaudeCode, "work").await else {
        panic!("expected a switch");
    };
    let Usage::Known(usage) = account.usage else {
        panic!("expected a reading, got {:?}", account.usage);
    };
    let used: Vec<f64> = usage.windows.iter().map(|window| window.used_percent).collect();
    assert_eq!(used, [18.0, 40.0]);
}

#[tokio::test]
async fn a_switch_saves_the_outgoing_login_with_its_newest_tokens_first() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    // Claude Code renews personal's tokens while it is in use, and nothing tells hotswap.
    s.world.renew_active(App::ClaudeCode);
    let newest = s.world.active_login(App::ClaudeCode).unwrap();

    s.use_account(App::ClaudeCode, "work").await.unwrap();

    let saved = s.world.saved_login(App::ClaudeCode, "personal").unwrap();
    assert!(World::same_tokens(App::ClaudeCode, &saved, &newest));
}

#[tokio::test]
async fn use_on_the_active_account_says_so_and_changes_nothing() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let reply = s.use_account(App::ClaudeCode, "personal").await;
    assert!(
        matches!(reply, Ok(Outcome::AlreadyOn { app: api::App::ClaudeCode, ref account, .. }) if account.name == "personal"),
        "{reply:?}"
    );
    assert!(!s.world.actions().contains(&Action::WroteLogin(App::ClaudeCode)));
}

#[tokio::test]
async fn use_refuses_a_signed_out_account_and_says_how_to_sign_in() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.revoke(Service::Anthropic, "work");
    s.list(None).await;
    let reply = s.use_account(App::ClaudeCode, "work").await;
    let details = reply.as_ref().err().and_then(|error| error.details.clone());
    assert_eq!(
        details,
        Some(ErrorDetails::SignedOut {
            reason: api::SignedOutReason::Rejected,
            email: Some("work@example.com".into()),
        })
    );
    let message = refusal(reply);
    assert_eq!(
        message,
        "claude-code: work is signed out (the service rejected it). Run hotswap claude-code login and sign in as \
         work@example.com."
    );
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("personal"));
}

#[tokio::test]
async fn use_refuses_a_name_with_no_saved_login() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let reply = s.use_account(App::ClaudeCode, "other").await;
    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::NoSuchAccount)
    );
    assert_eq!(refusal(reply), "claude-code: no saved account is named other");
    assert_eq!(
        refusal(s.use_account(App::Codex, "work").await),
        "codex: no saved account is named work"
    );
}

#[tokio::test]
async fn next_switches_to_the_account_with_the_most_room() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work", "spare", "personal"]).await;
    s.world.set_used(Service::Anthropic, "work", 50.0, 10.0);
    s.world.set_used(Service::Anthropic, "spare", 5.0, 30.0);
    s.world.set_used(Service::Anthropic, "personal", 90.0, 10.0);
    assert_eq!(switched_to(&s.next(App::ClaudeCode).await), "spare");
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("spare"));
}

#[tokio::test]
async fn next_uses_a_reserve_account_only_when_every_other_is_out() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work", "spare", "personal"]).await;
    s.request(Request::AccountsSetReserve {
        app: api::App::ClaudeCode,
        account: by_name("spare"),
        on: true,
        environment: None,
    })
    .await
    .unwrap();
    s.world.set_used(Service::Anthropic, "spare", 0.0, 0.0);
    s.world.set_used(Service::Anthropic, "work", 70.0, 0.0);
    assert_eq!(switched_to(&s.next(App::ClaudeCode).await), "work");

    s.advance(SignedDuration::from_mins(1)).await;
    s.world.set_used(Service::Anthropic, "personal", 100.0, 0.0);
    s.world.set_used(Service::Anthropic, "work", 100.0, 0.0);
    assert_eq!(switched_to(&s.next(App::ClaudeCode).await), "spare");
}

#[tokio::test]
async fn next_needs_two_saved_accounts() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    assert_eq!(
        refusal(s.next(App::ClaudeCode).await),
        "Need at least 2 saved accounts. Log in to another account first."
    );
}

#[tokio::test]
async fn next_with_every_other_account_out_says_when_the_first_is_back() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work", "spare", "personal"]).await;
    s.world.set_used(Service::Anthropic, "work", 100.0, 10.0);
    s.world.set_used(Service::Anthropic, "spare", 10.0, 100.0);
    let reply = s.next(App::ClaudeCode).await;
    assert_eq!(
        reply.as_ref().err().and_then(|error| error.details.clone()),
        Some(ErrorDetails::NoAccountWithRoom {
            first_back_at: Some((s.world.now() + SignedDuration::from_hours(1)).into()),
            any_signed_out: false,
        })
    );
    assert_eq!(
        refusal(reply),
        "Every other claude-code account is at its usage limit. The first one is back at 1 PM."
    );
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("personal"));
}

#[tokio::test]
async fn next_skips_signed_out_accounts_and_says_so_when_none_is_left() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work", "spare", "personal"]).await;
    s.world.set_used(Service::Anthropic, "work", 1.0, 1.0);
    s.world.revoke(Service::Anthropic, "work");
    assert_eq!(switched_to(&s.next(App::ClaudeCode).await), "spare");

    s.advance(SignedDuration::from_mins(1)).await;
    s.world.set_used(Service::Anthropic, "personal", 100.0, 0.0);
    assert_eq!(
        refusal(s.next(App::ClaudeCode).await),
        "Every other claude-code account is signed out or at its usage limit. The first one is back at 1:01 PM."
    );
}

#[tokio::test]
async fn a_codex_switch_quits_the_app_replaces_the_login_restarts_the_daemon_and_reopens_the_app() {
    let mut s = Scenario::two(App::Codex).await;
    s.world.open_app(App::Codex);
    let reply = s.use_account(App::Codex, "work").await;
    assert_eq!(switched_to(&reply), "work");
    assert_eq!(
        s.world.actions(),
        [
            Action::Quit(App::Codex),
            Action::WroteLogin(App::Codex),
            Action::RestartDaemon,
            Action::Open(App::Codex),
        ]
    );
    assert_eq!(s.world.active_handle(App::Codex).as_deref(), Some("work"));
}

#[tokio::test]
async fn a_codex_switch_with_the_app_closed_still_restarts_the_daemon() {
    let mut s = Scenario::two(App::Codex).await;
    s.use_account(App::Codex, "work").await.unwrap();
    assert_eq!(
        s.world.actions(),
        [Action::WroteLogin(App::Codex), Action::RestartDaemon]
    );
}

#[tokio::test]
async fn an_app_that_wont_quit_within_20_seconds_fails_the_switch_and_is_still_brought_back() {
    let mut s = Scenario::two(App::Codex).await;
    s.world.open_app(App::Codex);
    s.world.refuse_quit(App::Codex);
    let before = s.world.now();
    let reply = s.use_account(App::Codex, "work").await;
    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::AppDidNotQuit)
    );
    assert_eq!(
        refusal(reply),
        "The Codex app did not quit. Quit it yourself and try again."
    );
    assert_eq!(s.world.now().duration_since(before), SignedDuration::from_secs(20));
    assert_eq!(
        s.world.actions(),
        [
            Action::Quit(App::Codex),
            Action::RestartDaemon,
            Action::Open(App::Codex)
        ]
    );
    assert_eq!(s.world.active_handle(App::Codex).as_deref(), Some("personal"));
}

#[tokio::test]
async fn what_a_switch_cannot_bring_back_comes_back_as_warnings() {
    let mut s = Scenario::two(App::Codex).await;
    s.world.open_app(App::Codex);
    s.world.fail_restore(App::Codex);
    let Ok(Outcome::Switched { warnings, .. }) = s.use_account(App::Codex, "work").await else {
        panic!("expected a switch");
    };
    let codes: Vec<WarningCode> = warnings.iter().map(|warning| warning.code).collect();
    assert_eq!(codes, [WarningCode::RestartDaemonFailed, WarningCode::ReopenFailed]);
    assert_eq!(
        warnings[0].message,
        "codex: couldn't restart Codex's background daemon. Run codex app-server daemon restart."
    );
    assert!(
        s.world
            .log_lines()
            .iter()
            .any(|line| line.contains("Run codex app-server daemon restart."))
    );
}

#[tokio::test]
async fn a_desktop_switch_quits_the_app_saves_its_login_replaces_it_and_reopens_it() {
    let mut s = Scenario::two(App::ClaudeDesktop).await;
    s.world.open_app(App::ClaudeDesktop);
    // While the app runs, its files lag behind; it writes its newest login as it quits.
    s.world.renew_active(App::ClaudeDesktop);
    let newest = s.world.active_login(App::ClaudeDesktop).unwrap();

    s.use_account(App::ClaudeDesktop, "work").await.unwrap();

    assert_eq!(
        s.world.actions(),
        [
            Action::Quit(App::ClaudeDesktop),
            Action::WroteLogin(App::ClaudeDesktop),
            Action::Open(App::ClaudeDesktop),
        ]
    );
    let saved = s.world.saved_login(App::ClaudeDesktop, "personal").unwrap();
    assert!(saved.same_as(&newest));
    assert_eq!(s.world.active_handle(App::ClaudeDesktop).as_deref(), Some("work"));
}

#[tokio::test]
async fn a_claude_code_switch_quits_nothing() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.use_account(App::ClaudeCode, "work").await.unwrap();
    assert_eq!(s.world.actions(), [Action::WroteLogin(App::ClaudeCode)]);
}

#[tokio::test]
async fn the_snapshot_says_until_when_claude_code_sessions_settle_after_a_switch() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let switched_at = s.world.now();
    s.use_account(App::ClaudeCode, "work").await.unwrap();
    s.advance(SignedDuration::from_secs(12)).await;
    let accounts = s.list(Some(App::ClaudeCode)).await;
    let code = &accounts.apps[0];
    assert_eq!(
        code.settling_until,
        Some((switched_at + SignedDuration::from_secs(35)).into())
    );
    let last = code.last_switch.as_ref().unwrap();
    assert_eq!((last.at, last.to.name.as_str()), (switched_at.into(), "work"));
    s.advance(SignedDuration::from_secs(23)).await;
    let accounts = s.list(Some(App::ClaudeCode)).await;
    assert_eq!(accounts.apps[0].settling_until, None);
    assert!(accounts.apps[0].last_switch.is_some());
}

#[tokio::test]
async fn a_switch_is_logged_with_both_accounts() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.use_account(App::ClaudeCode, "work").await.unwrap();
    assert!(
        s.world
            .log_lines()
            .iter()
            .any(|line| line.ends_with("claude-code: use: personal -> work"))
    );
}
