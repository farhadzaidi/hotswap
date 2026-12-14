//! Switching with `use` and `next`, and what a switch does to each app.

use hotswap_core::model::{App, Service};
use hotswap_core::service::CallError;
use hotswap_protocol::accounts::{self as api, Usage, WarningCode};
use hotswap_protocol::error::{ErrorCode, ErrorDetails};
use hotswap_protocol::reply::Outcome;
use hotswap_sandbox::{Action, Reply, Scenario, World, use_request};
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
        picked,
        sessions_stay,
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
    assert_eq!(picked, None, "a switch by name chooses nothing");
    assert!(!sessions_stay, "Claude Code's sessions move with the switch");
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

    // Looked at before the loop renews the outgoing login, which a later test covers.
    s.start_request(use_request(App::ClaudeCode, "work")).await;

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
        "claude-code: work is signed out; sign in again with hotswap claude-code login as work@example.com"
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
    let reply = s.next(App::ClaudeCode).await;
    assert_eq!(switched_to(&reply), "spare");
    assert!(
        matches!(
            reply,
            Ok(Outcome::Switched {
                picked: Some(api::Picked::MostRoom),
                ..
            })
        ),
        "{reply:?}"
    );
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("spare"));
}

#[tokio::test]
async fn next_spares_the_account_the_desktop_app_uses_unless_it_has_far_more_room() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work", "spare", "personal"]).await;
    s.sign_in(App::ClaudeDesktop, "spare").await;
    s.world.set_used(Service::Anthropic, "work", 25.0, 10.0);
    s.world.set_used(Service::Anthropic, "spare", 10.0, 10.0);
    assert_eq!(switched_to(&s.next(App::ClaudeCode).await), "work");

    s.use_account(App::ClaudeCode, "personal").await.unwrap();
    s.world.set_used(Service::Anthropic, "work", 35.0, 10.0);
    // Past the time a reading is reused, so `next` reads work's new usage.
    s.advance(SignedDuration::from_mins(1)).await;
    assert_eq!(switched_to(&s.next(App::ClaudeCode).await), "spare");
}

#[tokio::test]
async fn next_needs_two_saved_accounts() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    assert_eq!(
        refusal(s.next(App::ClaudeCode).await),
        "claude-code: only one saved account; add another with hotswap claude-code login"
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
        "claude-code: no other account can take over: work is out until 1 PM · spare is out until Tue 12 PM"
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
        "claude-code: no other account can take over: work is signed out · personal is out until 1:01 PM"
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
async fn a_codex_app_running_without_a_window_comes_back_hidden_after_a_switch() {
    let mut s = Scenario::two(App::Codex).await;
    s.world.open_app(App::Codex);
    s.world.close_window(App::Codex);
    s.use_account(App::Codex, "work").await.unwrap();
    assert_eq!(
        s.world.actions(),
        [
            Action::Quit(App::Codex),
            Action::WroteLogin(App::Codex),
            Action::RestartDaemon,
            Action::OpenHidden(App::Codex),
        ]
    );
}

#[tokio::test]
async fn the_desktop_app_always_comes_back_with_its_window() {
    let mut s = Scenario::two(App::ClaudeDesktop).await;
    s.world.open_app(App::ClaudeDesktop);
    s.world.close_window(App::ClaudeDesktop);
    s.use_account(App::ClaudeDesktop, "work").await.unwrap();
    assert_eq!(s.world.actions().last(), Some(&Action::Open(App::ClaudeDesktop)));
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
        "the Codex app didn't quit; quit it yourself and try again"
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
async fn a_codex_switch_says_running_sessions_keep_their_account_only_while_a_codex_session_runs() {
    let sessions_stay = |reply: &Reply| match reply {
        Ok(Outcome::Switched { sessions_stay, .. }) => *sessions_stay,
        other => panic!("expected a switch, got {other:?}"),
    };
    let mut s = Scenario::two(App::Codex).await;
    // Codex's daemon moves to the new account when the switch restarts it.
    s.world.start_process(
        10,
        &["codex", "app-server", "--listen", "unix:///s", "--managed-daemon"],
    );
    assert!(!sessions_stay(&s.use_account(App::Codex, "work").await));

    s.world.start_process(11, &["/usr/local/bin/codex", "resume"]);
    assert!(sessions_stay(&s.use_account(App::Codex, "personal").await));

    s.world.end_process(11);
    assert!(!sessions_stay(&s.next(App::Codex).await));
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
        "codex: couldn't restart Codex's background process; restart it with codex app-server daemon restart"
    );
    assert!(
        s.world
            .log_lines()
            .iter()
            .any(|line| line.contains("restart it with codex app-server daemon restart"))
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
        Some((switched_at + SignedDuration::from_secs(65)).into())
    );
    let last = code.last_switch.as_ref().unwrap();
    assert_eq!((last.at, last.to.name.as_str()), (switched_at.into(), "work"));
    s.advance(SignedDuration::from_secs(53)).await;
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

#[tokio::test]
async fn a_switch_that_cannot_tell_whether_the_app_runs_leaves_its_login_alone() {
    let mut s = Scenario::two(App::ClaudeDesktop).await;
    s.world.open_app(App::ClaudeDesktop);
    s.world.fail_running_checks(App::ClaudeDesktop);
    let active = s.world.active_login(App::ClaudeDesktop).unwrap();

    let Err(error) = s.use_account(App::ClaudeDesktop, "work").await else {
        panic!("expected the switch to fail");
    };

    assert_eq!(error.code, ErrorCode::Internal);
    assert!(!s.world.actions().contains(&Action::WroteLogin(App::ClaudeDesktop)));
    assert!(s.world.active_login(App::ClaudeDesktop).unwrap().same_as(&active));
    assert!(s.logged_text("couldn't tell whether the app runs: the process list can't be read"));
    // Listing only reads, so it goes on as if the app were closed.
    s.list(Some(App::ClaudeDesktop)).await;
}

#[tokio::test]
async fn a_codex_switch_checks_whether_the_app_runs_before_renewing_the_target() {
    let mut s = Scenario::two(App::Codex).await;
    s.advance(SignedDuration::from_hours(9)).await;
    s.world.open_app(App::Codex);
    s.world.fail_running_checks(App::Codex);
    let work = s.world.saved_login(App::Codex, "work").unwrap();

    let error = s.use_account(App::Codex, "work").await.unwrap_err();

    assert_eq!(error.code, ErrorCode::Internal);
    assert_eq!(s.switches(App::Codex), 0);
    assert!(s.world.saved_login(App::Codex, "work").unwrap().same_as(&work));
}

#[tokio::test]
async fn codex_next_checks_whether_the_app_runs_before_renewing_the_target() {
    let app = App::Codex;
    let mut s = Scenario::two(app).await;
    s.advance(SignedDuration::from_hours(9)).await;
    s.world.open_app(app);
    s.world.fail_running_checks(app);
    let work = s.world.saved_login(app, "work").unwrap();
    let active = s.world.active_login(app).unwrap();

    let error = s.next(app).await.unwrap_err();

    assert_eq!(error.code, ErrorCode::Internal);
    assert!(s.logged_text("couldn't tell whether the app runs"));
    assert_eq!(s.switches(app), 0);
    assert!(s.world.active_login(app).unwrap().same_as(&active));
    assert!(s.world.saved_login(app, "work").unwrap().same_as(&work));
}

#[tokio::test]
async fn codex_next_renews_an_expired_choice_when_the_app_check_succeeds() {
    let app = App::Codex;
    let mut s = Scenario::two(app).await;
    s.advance(SignedDuration::from_hours(9)).await;
    s.world.renew_active(app);
    s.world.open_app(app);
    s.world.set_used(Service::OpenAi, "personal", 80.0, 70.0);
    s.world.set_used(Service::OpenAi, "work", 10.0, 20.0);
    let work = s.world.saved_login(app, "work").unwrap();

    let reply = s.next(app).await;

    assert_eq!(switched_to(&reply), "work");
    assert_eq!(s.world.usage_calls(Service::OpenAi, "work"), 1);
    let renewed = s.world.saved_login(app, "work").unwrap();
    assert!(!World::same_tokens(app, &work, &renewed));
    assert!(s.world.active_login(app).unwrap().same_as(&renewed));
    assert_eq!(
        s.world.actions(),
        [
            Action::Quit(app),
            Action::WroteLogin(app),
            Action::RestartDaemon,
            Action::Open(app)
        ]
    );
}

#[tokio::test]
async fn codex_next_quits_an_app_that_opens_while_usage_is_being_read() {
    let app = App::Codex;
    let mut s = Scenario::two(app).await;
    s.world.set_used(Service::OpenAi, "personal", 80.0, 70.0);
    s.world.set_used(Service::OpenAi, "work", 10.0, 20.0);
    s.world
        .queue_usage(Service::OpenAi, "work", [Err(CallError::Status(503))]);
    let world = s.world.clone();
    assert!(!world.app_running(app));

    // The fake clock yields while waiting to retry the usage call.
    let (reply, ()) = tokio::join!(biased; s.next(app), async {
        assert_eq!(world.usage_calls(Service::OpenAi, "work"), 1);
        world.open_app(app);
    });

    assert_eq!(switched_to(&reply), "work");
    assert_eq!(world.usage_calls(Service::OpenAi, "work"), 2);
    assert_eq!(
        world.actions(),
        [
            Action::Quit(app),
            Action::WroteLogin(app),
            Action::RestartDaemon,
            Action::Open(app)
        ]
    );
}

#[tokio::test]
async fn codex_next_leaves_the_login_alone_when_the_second_process_check_fails() {
    let app = App::Codex;
    let mut s = Scenario::two(app).await;
    s.world.open_app(app);
    s.world.set_used(Service::OpenAi, "personal", 80.0, 70.0);
    s.world.set_used(Service::OpenAi, "work", 10.0, 20.0);
    s.world
        .queue_usage(Service::OpenAi, "work", [Err(CallError::Status(503))]);
    let world = s.world.clone();
    let active = world.active_login(app).unwrap();

    let (reply, ()) = tokio::join!(biased; s.next(app), async {
        assert_eq!(world.usage_calls(Service::OpenAi, "work"), 1);
        world.fail_running_checks(app);
    });

    assert_eq!(reply.unwrap_err().code, ErrorCode::Internal);
    assert_eq!(world.usage_calls(Service::OpenAi, "work"), 2);
    assert_eq!(world.actions(), []);
    assert!(world.app_running(app));
    assert!(world.active_login(app).unwrap().same_as(&active));
}

#[tokio::test]
async fn a_claude_code_switch_renews_the_outgoing_login_so_sessions_still_on_it_move_over() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let before = s.world.saved_login(App::ClaudeCode, "personal").unwrap();

    s.use_account(App::ClaudeCode, "work").await.unwrap();

    let after = s.world.saved_login(App::ClaudeCode, "personal").unwrap();
    assert!(!World::same_tokens(App::ClaudeCode, &before, &after));
    assert_eq!(
        s.world.token_owner(App::ClaudeCode, &after).as_deref(),
        Some("personal")
    );
    assert!(s.logged_line("claude-code: moved sessions still on personal to the account in use"));
    // The login switched to is the app's own now, which it renews itself.
    let work = s.world.saved_login(App::ClaudeCode, "work").unwrap();
    assert!(World::same_tokens(
        App::ClaudeCode,
        &work,
        &s.world.active_login(App::ClaudeCode).unwrap()
    ));
}

#[tokio::test]
async fn a_renewal_that_fails_is_only_logged_and_the_switch_stands() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world
        .set_renewal(Service::Anthropic, "personal", Some(CallError::Network("down".into())));

    let reply = s.use_account(App::ClaudeCode, "work").await;

    assert!(matches!(reply, Ok(Outcome::Switched { .. })), "{reply:?}");
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("work"));
    assert!(s.logged_text("claude-code: sessions still on personal stay on it until they restart ("));
    assert!(!s.logged_text("personal is signed out"));
}

#[tokio::test]
async fn a_renewal_the_service_rejects_marks_the_outgoing_login_expired() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world
        .set_renewal(Service::Anthropic, "personal", Some(CallError::Status(400)));

    s.use_account(App::ClaudeCode, "work").await.unwrap();

    assert!(s.logged_line(
        "claude-code: personal is signed out (login expired); sign in again with hotswap claude-code login"
    ));
}

#[tokio::test]
async fn a_login_switched_back_to_before_its_renewal_runs_is_not_renewed() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let personal = s.world.saved_login(App::ClaudeCode, "personal").unwrap();

    // Both switches land before the loop gets to the renewals they leave.
    s.start_request(use_request(App::ClaudeCode, "work")).await;
    s.start_request(use_request(App::ClaudeCode, "personal")).await;
    s.advance(SignedDuration::ZERO).await;

    let active = s.world.active_login(App::ClaudeCode).unwrap();
    assert!(World::same_tokens(App::ClaudeCode, &active, &personal));
    assert!(!s.logged_text("moved sessions still on personal"));
    assert!(s.logged_text("moved sessions still on work"));
}

#[tokio::test]
async fn an_unsaved_outgoing_login_and_codex_switches_renew_nothing() {
    let mut s = Scenario::two(App::Codex).await;
    s.use_account(App::Codex, "work").await.unwrap();
    assert!(!s.logged_text("renewed"));

    let mut s = Scenario::two(App::ClaudeCode).await;
    // An access token nobody can name: hotswap can't save it, so it has no saved login to renew.
    s.world.add_account(Service::Anthropic, "stranger");
    s.world.sign_in(App::ClaudeCode, "stranger");
    s.world.revoke(Service::Anthropic, "stranger");
    s.use_account(App::ClaudeCode, "work").await.unwrap();
    assert!(!s.logged_text("renewed"));
}
