//! Saving logins: whose each one is, keeping saved copies current, and renewing them. `sign_in.rs` covers
//! signing in.

use hotswap_core::model::{App, Service};
use hotswap_core::service::CallError;
use hotswap_engine::ports::{Ports, Vault};
use hotswap_protocol::accounts::{SignedOutReason, Usage};
use hotswap_protocol::error::ErrorCode;
use hotswap_protocol::reply::Outcome;
use hotswap_sandbox::{Action, FakePorts, REFRESH_LIFETIME, Scenario, World, entry, key};
use jiff::SignedDuration;
use serde_json::{Value, json};

fn account_names(s: &Scenario) -> Vec<String> {
    s.engine()
        .state()
        .accounts
        .iter()
        .map(|saved| saved.account.name.to_string())
        .collect()
}

#[tokio::test]
async fn a_login_made_in_the_app_is_saved_under_a_name_from_its_profile() {
    let s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    assert_eq!(account_names(&s), ["work"]);
    assert!(s.world.saved_login(App::ClaudeCode, "work").is_some());
    assert_eq!(s.log_count("claude-code: saved work"), 1);
}

#[tokio::test]
async fn the_list_shows_when_a_claude_code_login_expires() {
    let mut s = Scenario::new();
    s.world.add_account(Service::Anthropic, "work");
    let signed_in_at = s.world.now();
    s.sign_in(App::ClaudeCode, "work").await;
    let accounts = s.list(None).await;
    assert_eq!(
        entry(&accounts, App::ClaudeCode, "work").expires_at,
        Some((signed_in_at + REFRESH_LIFETIME).into())
    );
}

#[tokio::test]
async fn accounts_keep_the_order_they_were_first_saved_in() {
    let s = Scenario::with_accounts(App::ClaudeCode, &["work", "personal", "spare"]).await;
    assert_eq!(account_names(&s), ["work", "personal", "spare"]);
}

#[tokio::test]
async fn an_anthropic_account_has_one_name_across_both_claude_apps() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    s.sign_in(App::ClaudeDesktop, "work").await;
    assert_eq!(account_names(&s), ["work"]);
    let accounts = s.list(None).await;
    for app in [App::ClaudeCode, App::ClaudeDesktop] {
        let work = entry(&accounts, app, "work");
        assert_eq!(work.key, key(Service::Anthropic, "work").as_str(), "{app}");
        assert!(work.in_use, "{app}");
    }
}

#[tokio::test]
async fn an_anthropic_and_an_openai_account_may_share_a_name() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    s.world.add_account(Service::OpenAi, "work");
    s.sign_in(App::Codex, "work").await;
    assert_eq!(account_names(&s), ["work", "work"]);
}

#[tokio::test]
async fn a_token_renewed_by_the_app_replaces_the_saved_copy() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    s.world.renew_active(App::ClaudeCode);
    s.login_file_changed(App::ClaudeCode).await;
    let saved = s.world.saved_login(App::ClaudeCode, "work").unwrap();
    assert!(World::same_tokens(
        App::ClaudeCode,
        &saved,
        &s.world.active_login(App::ClaudeCode).unwrap()
    ));
    assert_eq!(s.log_count("claude-code: updated work"), 1);
}

#[tokio::test]
async fn several_login_file_changes_within_a_second_are_handled_once() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    for _ in 0..3 {
        s.world.renew_active(App::Codex);
        s.world.touch_login_file(App::Codex);
    }
    s.login_file_changed(App::Codex).await;
    assert_eq!(s.log_count("codex: updated work"), 1);
}

#[tokio::test]
async fn a_stale_claude_json_naming_another_account_never_files_a_login_under_it() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let work_before = s.world.saved_login(App::ClaudeCode, "work").unwrap();
    // A running session writes back a `~/.claude.json` that still names work, while the tokens are personal's.
    s.world.renew_active(App::ClaudeCode);
    s.world.write_stale_claude_json("work");
    s.login_file_changed(App::ClaudeCode).await;

    let personal = s.world.saved_login(App::ClaudeCode, "personal").unwrap();
    assert_eq!(
        s.world.token_owner(App::ClaudeCode, &personal).as_deref(),
        Some("personal")
    );
    assert_eq!(World::named_account(&personal).as_deref(), Some("personal"));
    let work = s.world.saved_login(App::ClaudeCode, "work").unwrap();
    assert!(work.same_as(&work_before));
}

#[tokio::test]
async fn a_new_login_whose_claude_json_names_another_account_is_not_saved() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    s.world.add_account(Service::Anthropic, "spare");
    s.world.sign_in(App::ClaudeCode, "spare");
    s.world.write_stale_claude_json("work");
    s.login_file_changed(App::ClaudeCode).await;
    assert_eq!(account_names(&s), ["work"]);
    assert!(s.world.saved_login(App::ClaudeCode, "spare").is_none());
}

#[tokio::test]
async fn an_unreachable_profile_endpoint_is_tried_three_times_and_saves_nothing() {
    let mut s = Scenario::new();
    s.world.add_account(Service::Anthropic, "work");
    s.world.set_unreachable(Service::Anthropic, true);
    let before = s.world.now();
    s.world.sign_in(App::ClaudeCode, "work");
    s.world.touch_login_file(App::ClaudeCode);
    s.login_file_changed(App::ClaudeCode).await;
    assert_eq!(account_names(&s), Vec::<String>::new());
    assert_eq!(s.log_count("couldn't reach Anthropic to identify a login"), 1);
    // A second of settling, then pauses of half a second and one second between the three tries.
    assert!(s.world.now().duration_since(before) >= SignedDuration::from_millis(2500));
}

#[tokio::test]
async fn a_desktop_login_is_saved_by_a_list_once_the_service_confirms_it() {
    let mut s = Scenario::new();
    s.world.add_account(Service::Anthropic, "work");
    s.world.sign_in(App::ClaudeDesktop, "work");
    s.list(None).await;
    assert_eq!(account_names(&s), ["work"]);
    assert!(s.world.saved_login(App::ClaudeDesktop, "work").is_some());
}

#[tokio::test]
async fn a_desktop_login_the_service_cannot_confirm_is_not_saved() {
    let mut s = Scenario::new();
    s.world.add_account(Service::Anthropic, "work");
    s.world.sign_in(App::ClaudeDesktop, "work");
    s.world.revoke(Service::Anthropic, "work");
    s.list(None).await;
    assert_eq!(account_names(&s), Vec::<String>::new());
}

#[tokio::test]
async fn a_codex_login_is_named_from_its_id_token() {
    let s = Scenario::with_accounts(App::Codex, &["work"]).await;
    let saved = &s.engine().state().accounts[0];
    assert_eq!(saved.account.key, key(Service::OpenAi, "work"));
    assert_eq!(saved.account.email.as_deref(), Some("work@example.com"));
}

#[tokio::test]
async fn an_expired_saved_login_is_renewed_and_saved_before_its_usage_call_and_kept_when_that_fails() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let before = s.world.saved_login(App::ClaudeCode, "work").unwrap();
    s.advance(SignedDuration::from_hours(9)).await;
    s.world
        .set_usage(Service::Anthropic, "work", Err(CallError::Status(500)));

    s.list(None).await;

    let after = s.world.saved_login(App::ClaudeCode, "work").unwrap();
    assert!(!World::same_tokens(App::ClaudeCode, &before, &after));
    assert_eq!(s.world.token_owner(App::ClaudeCode, &after).as_deref(), Some("work"));
    // The usage call failed, was tried again, and the renewed login stayed saved.
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 2);
}

#[tokio::test]
async fn a_renewed_codex_login_is_saved_as_codex_writes_it() {
    let mut s = Scenario::two(App::Codex).await;
    s.advance(SignedDuration::from_hours(9)).await;
    s.list(Some(App::Codex)).await;
    let saved = s.world.saved_login(App::Codex, "work").unwrap();
    assert_eq!(s.world.token_owner(App::Codex, &saved).as_deref(), Some("work"));
    assert_eq!(s.world.usage_calls(Service::OpenAi, "work"), 1);
}

#[tokio::test]
async fn a_saved_login_whose_renewal_is_refused_is_marked_login_expired() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.advance(SignedDuration::from_hours(9)).await;
    s.world
        .set_renewal(Service::Anthropic, "work", Some(CallError::Status(400)));
    let accounts = s.list(Some(App::ClaudeCode)).await;
    let mark = entry(&accounts, App::ClaudeCode, "work").signed_out.clone().unwrap();
    assert_eq!(mark.reason, SignedOutReason::Expired);
    assert_eq!(mark.message, "login expired");
    assert_eq!(
        s.log_count("claude-code: work is signed out (login expired); sign in again with hotswap claude-code login"),
        1
    );
}

#[tokio::test]
async fn a_renewal_that_fails_for_a_moment_changes_nothing() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let before = s.world.saved_login(App::ClaudeCode, "work").unwrap();
    s.advance(SignedDuration::from_hours(9)).await;
    s.world
        .set_renewal(Service::Anthropic, "work", Some(CallError::Network("reset".into())));
    let accounts = s.list(Some(App::ClaudeCode)).await;
    let work = entry(&accounts, App::ClaudeCode, "work");
    assert!(matches!(work.usage, Usage::Unknown { .. }), "{work:?}");
    assert_eq!(work.signed_out, None);
    assert!(s.world.saved_login(App::ClaudeCode, "work").unwrap().same_as(&before));
    assert!(
        s.engine().state().accounts[0].logins[&App::ClaudeCode]
            .meta
            .signed_out
            .is_none()
    );
}

#[tokio::test]
async fn the_in_use_login_is_never_renewed_and_reads_as_unknown_once_expired() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let before = s.world.saved_login(App::ClaudeCode, "personal").unwrap();
    // The app hasn't renewed its login, so hotswap can't ask whose it is; only its saved copy names it.
    s.advance(SignedDuration::from_hours(9)).await;
    let accounts = s.list(Some(App::ClaudeCode)).await;

    let personal = entry(&accounts, App::ClaudeCode, "personal");
    assert!(matches!(personal.usage, Usage::Unknown { .. }), "{personal:?}");
    assert_eq!(personal.signed_out, None);
    assert!(personal.in_use);
    assert!(
        s.world
            .saved_login(App::ClaudeCode, "personal")
            .unwrap()
            .same_as(&before)
    );
    assert_eq!(s.world.usage_calls(Service::Anthropic, "personal"), 0);
}

#[tokio::test]
async fn switching_to_an_expired_saved_login_renews_it_first() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.advance(SignedDuration::from_hours(9)).await;
    s.use_account(App::ClaudeCode, "work").await.unwrap();
    let active = s.world.active_login(App::ClaudeCode).unwrap();
    assert!(World::same_tokens(
        App::ClaudeCode,
        &active,
        &s.world.saved_login(App::ClaudeCode, "work").unwrap()
    ));
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("work"));
}

#[tokio::test]
async fn switching_to_a_saved_login_whose_renewal_is_refused_is_refused() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.advance(SignedDuration::from_hours(9)).await;
    s.world
        .set_renewal(Service::Anthropic, "work", Some(CallError::Status(401)));
    let Err(error) = s.use_account(App::ClaudeCode, "work").await else {
        panic!("expected a refusal");
    };
    assert_eq!(error.code, ErrorCode::SignedOut);
    assert_eq!(
        error.message,
        "claude-code: work's login expired; sign in again with hotswap claude-code login as work@example.com"
    );
    assert!(!s.world.actions().contains(&Action::WroteLogin(App::ClaudeCode)));
}

#[tokio::test]
async fn a_switch_whose_renewed_login_cannot_be_saved_leaves_the_app_on_its_login() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.advance(SignedDuration::from_hours(9)).await;
    let active = s.world.active_login(App::ClaudeCode).unwrap();
    // The service issues new tokens, which end work's saved ones, but they can't be saved.
    s.world.fail_vault_writes();

    let Err(error) = s.use_account(App::ClaudeCode, "work").await else {
        panic!("expected the switch to fail");
    };

    assert_eq!(error.code, ErrorCode::Internal);
    assert!(!s.world.actions().contains(&Action::WroteLogin(App::ClaudeCode)));
    assert!(s.world.active_login(App::ClaudeCode).unwrap().same_as(&active));
    assert!(s.logged_text("couldn't save the renewed login: the vault is read-only"));
}

#[tokio::test]
async fn a_switch_that_cannot_apply_renewed_tokens_leaves_the_app_on_its_login() {
    let app = App::ClaudeCode;
    let mut s = Scenario::two(app).await;
    s.advance(SignedDuration::from_hours(9)).await;
    let active = s.world.active_login(app).unwrap();
    let mut work = s.world.saved_login(app, "work").unwrap();
    let oauth: Value = serde_json::from_slice(work.get("oauth").unwrap()).unwrap();
    // The login fields deserialize from a sequence, but applying tokens takes an object.
    let sequence = json!([
        oauth["accessToken"],
        oauth["refreshToken"],
        oauth["expiresAt"],
        oauth["refreshTokenExpiresAt"],
        oauth["scopes"],
    ]);
    work.insert("oauth", serde_json::to_vec(&sequence).unwrap());
    FakePorts::new(&s.world)
        .vault()
        .put(app, &key(Service::Anthropic, "work"), &work)
        .await
        .unwrap();

    let error = s.use_account(app, "work").await.unwrap_err();

    assert_eq!(error.code, ErrorCode::Internal);
    assert!(s.logged_text("couldn't apply the renewed tokens"));
    assert_eq!(s.switches(app), 0);
    assert!(s.world.active_login(app).unwrap().same_as(&active));
}

#[tokio::test]
async fn a_switch_with_an_unreadable_renewal_answer_leaves_the_app_on_its_login() {
    let app = App::ClaudeCode;
    let mut s = Scenario::two(app).await;
    s.advance(SignedDuration::from_hours(9)).await;
    let active = s.world.active_login(app).unwrap();
    // An unreadable success answer can arrive after the service replaced the old refresh token.
    s.world.set_renewal(
        Service::Anthropic,
        "work",
        Some(CallError::BadAnswer("unexpected JSON at line 1, column 2".into())),
    );

    let reply = s.use_account(app, "work").await;

    assert!(reply.is_err(), "expected the switch to fail");
    assert_eq!(s.switches(app), 0);
    assert!(s.world.active_login(app).unwrap().same_as(&active));
}

#[tokio::test]
async fn no_saved_login_is_renewed_for_usage_while_the_apps_login_cannot_be_read() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    // The app moved to work's login by itself, with account details that can't be read, so the app may
    // hold the refresh token a renewal would end.
    let mut moved = s.world.saved_login(App::ClaudeCode, "work").unwrap();
    moved.insert("account", b"{".to_vec());
    s.world.set_active_login(App::ClaudeCode, moved);
    let work = s.world.saved_login(App::ClaudeCode, "work").unwrap();
    s.advance(SignedDuration::from_hours(9)).await;

    let accounts = s.list(Some(App::ClaudeCode)).await;

    assert!(s.world.saved_login(App::ClaudeCode, "work").unwrap().same_as(&work));
    let entry = entry(&accounts, App::ClaudeCode, "work");
    assert!(matches!(entry.usage, Usage::Unknown { .. }), "{entry:?}");
    assert_eq!(entry.signed_out, None);
}

#[tokio::test]
async fn a_login_used_by_the_app_is_not_renewed_for_usage_when_its_active_access_token_is_missing() {
    let app = App::ClaudeCode;
    let mut s = Scenario::two(app).await;
    s.advance(SignedDuration::from_hours(9)).await;
    let work = s.world.saved_login(app, "work").unwrap();
    let mut active = work.clone();
    let mut oauth: Value = serde_json::from_slice(active.get("oauth").unwrap()).unwrap();
    oauth.as_object_mut().unwrap().remove("accessToken");
    active.insert("oauth", serde_json::to_vec(&oauth).unwrap());
    s.world.set_active_login(app, active);

    let accounts = s.list(Some(app)).await;

    assert!(s.world.saved_login(app, "work").unwrap().same_as(&work));
    assert!(matches!(entry(&accounts, app, "work").usage, Usage::Unknown { .. }));
}

#[tokio::test]
async fn a_switch_does_not_renew_a_target_login_the_app_may_already_use() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.advance(SignedDuration::from_hours(9)).await;
    let work = s.world.saved_login(App::ClaudeCode, "work").unwrap();
    // Claude Code signed in to work itself, but its account details can't be read.
    let mut active = work.clone();
    active.insert("account", b"{".to_vec());
    s.world.set_active_login(App::ClaudeCode, active);

    let reply = s.use_account(App::ClaudeCode, "work").await;

    assert!(matches!(reply, Ok(Outcome::Switched { .. })), "{reply:?}");
    assert!(s.world.active_login(App::ClaudeCode).unwrap().same_as(&work));
    assert!(s.world.saved_login(App::ClaudeCode, "work").unwrap().same_as(&work));
}

#[tokio::test]
async fn a_codex_login_with_only_a_refresh_token_blocks_renewals_for_usage() {
    let app = App::Codex;
    let mut s = Scenario::two(app).await;
    s.advance(SignedDuration::from_hours(9)).await;
    let work = s.world.saved_login(app, "work").unwrap();
    let mut active = work.clone();
    let mut auth: Value = serde_json::from_slice(active.get("auth").unwrap()).unwrap();
    auth["tokens"].as_object_mut().unwrap().remove("access_token");
    active.insert("auth", serde_json::to_vec(&auth).unwrap());
    s.world.set_active_login(app, active);

    let accounts = s.list(Some(app)).await;

    assert!(s.world.saved_login(app, "work").unwrap().same_as(&work));
    let work = entry(&accounts, app, "work");
    assert!(matches!(work.usage, Usage::Unknown { .. }));
    assert_eq!(work.signed_out, None);
}

#[tokio::test]
async fn a_blank_active_access_token_leaves_the_saved_login_intact_and_blocks_renewal() {
    for app in [App::ClaudeCode, App::Codex] {
        let mut s = Scenario::two(app).await;
        s.advance(SignedDuration::from_hours(9)).await;
        let work = s.world.saved_login(app, "work").unwrap();
        let mut active = work.clone();
        let (part, pointer) = match app {
            App::ClaudeCode => ("oauth", "/accessToken"),
            App::Codex => ("auth", "/tokens/access_token"),
            App::ClaudeDesktop => unreachable!(),
        };
        let mut tokens: Value = serde_json::from_slice(active.get(part).unwrap()).unwrap();
        *tokens.pointer_mut(pointer).unwrap() = json!(" \t");
        active.insert(part, serde_json::to_vec(&tokens).unwrap());
        s.world.set_active_login(app, active.clone());

        let accounts = s.list(Some(app)).await;

        assert!(s.world.active_login(app).unwrap().same_as(&active), "{app}");
        assert!(s.world.saved_login(app, "work").unwrap().same_as(&work), "{app}");
        let work = entry(&accounts, app, "work");
        assert!(matches!(work.usage, Usage::Unknown { .. }), "{app}");
        assert_eq!(work.signed_out, None, "{app}");
    }
}

#[tokio::test]
async fn use_goes_on_without_saving_an_active_login_nobody_can_name() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.add_account(Service::Anthropic, "stranger");
    s.world.sign_in(App::ClaudeCode, "stranger");
    s.world.revoke(Service::Anthropic, "stranger");
    let reply = s.use_account(App::ClaudeCode, "work").await;
    assert!(
        matches!(reply, Ok(Outcome::Switched { from: None, .. })),
        "the outgoing login had no account to name: {reply:?}"
    );
    assert_eq!(
        s.log_count("couldn't identify the active login, so it goes without being saved"),
        1
    );
    assert_eq!(account_names(&s), ["work", "personal"]);
}
