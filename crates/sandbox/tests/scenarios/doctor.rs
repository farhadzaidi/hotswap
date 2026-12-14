//! What the daemon reports for `install` and `doctor`: `accounts.list` without a refresh,
//! and `accounts.verify`.

use hotswap_core::model::{App, Service};
use hotswap_engine::ports::{Ports, Vault};
use hotswap_protocol::accounts::{self as api, Accounts, ActiveAccount, AppEntry, Misfiled};
use hotswap_protocol::error::ErrorCode;
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_sandbox::{FakePorts, Scenario, key};

/// The snapshot `install` and `doctor` take: no usage read.
async fn listed(s: &mut Scenario) -> Accounts {
    let list = Request::AccountsList {
        apps: None,
        refresh: false,
        environment: None,
    };
    match s.request(list).await {
        Ok(Outcome::Accounts { accounts }) => accounts,
        other => panic!("expected the accounts, got {other:?}"),
    }
}

fn app(accounts: &Accounts, wanted: App) -> &AppEntry {
    match accounts.apps.iter().find(|entry| entry.app == api::App::from(wanted)) {
        Some(entry) => entry,
        None => panic!("no entry for {wanted}"),
    }
}

async fn verified(s: &mut Scenario) -> Vec<Misfiled> {
    match s.request(Request::AccountsVerify).await {
        Ok(Outcome::Verified { misfiled }) => misfiled,
        other => panic!("expected the verified logins, got {other:?}"),
    }
}

#[tokio::test]
async fn listing_without_a_refresh_saves_a_new_active_login_and_names_each_apps_account() {
    let mut s = Scenario::new();
    s.world.add_account(Service::OpenAi, "work");
    s.world.sign_in(App::Codex, "work");

    let accounts = listed(&mut s).await;

    let actives: Vec<(api::App, &ActiveAccount)> =
        accounts.apps.iter().map(|entry| (entry.app, &entry.active)).collect();
    assert!(matches!(
        actives[..],
        [
            (api::App::ClaudeCode, ActiveAccount::None),
            (api::App::ClaudeDesktop, ActiveAccount::None),
            (api::App::Codex, ActiveAccount::Saved(api::AccountId { name, .. })),
        ] if name == "work"
    ));
    assert!(s.world.saved_login(App::Codex, "work").is_some());
    assert_eq!(s.world.usage_calls(Service::OpenAi, "work"), 0, "no usage is read");
}

#[tokio::test]
async fn the_snapshot_lists_each_saved_login_with_its_marks() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.revoke(Service::Anthropic, "work");
    s.list(None).await;

    let accounts = listed(&mut s).await;

    let code = app(&accounts, App::ClaudeCode);
    assert!(matches!(&code.active, ActiveAccount::Saved(account) if account.name == "personal"));
    let names: Vec<&str> = code.accounts.iter().map(|account| account.name.as_str()).collect();
    assert_eq!(names, ["work", "personal"]);
    assert!(code.accounts[0].signed_out.is_some());
    assert!(code.accounts[1].signed_out.is_none());
    assert_eq!(verified(&mut s).await, []);
    assert_eq!(app(&accounts, App::Codex).accounts.len(), 0);
}

#[tokio::test]
async fn a_saved_claude_code_login_whose_token_belongs_to_another_account_is_reported() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.misfile_saved_login(App::ClaudeCode, "personal", "work");

    assert_eq!(
        verified(&mut s).await,
        [Misfiled {
            app: api::App::ClaudeCode,
            account: api::AccountId {
                key: key(Service::Anthropic, "work").to_string(),
                name: String::from("work"),
            },
        }]
    );
}

#[tokio::test]
async fn verification_doesnt_report_a_clean_result_when_anthropic_cant_identify_a_saved_login() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.misfile_saved_login(App::ClaudeCode, "personal", "work");
    s.world.set_unreachable(Service::Anthropic, true);

    let unavailable = s.request(Request::AccountsVerify).await;
    assert!(s.logged_text("couldn't reach Anthropic to identify a login"));

    s.world.set_unreachable(Service::Anthropic, false);
    let recovered = verified(&mut s).await;
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].account.name, "work");
    assert!(
        !matches!(unavailable, Ok(Outcome::Verified { misfiled }) if misfiled.is_empty()),
        "the daemon reported no misfiled logins without identifying the saved token"
    );
}

#[tokio::test]
async fn verification_fails_when_a_listed_login_is_missing_from_the_vault() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let ports = FakePorts::new(&s.world);
    ports
        .vault()
        .delete(App::ClaudeCode, &key(Service::Anthropic, "work"))
        .await
        .unwrap();

    let accounts = listed(&mut s).await;
    assert!(
        app(&accounts, App::ClaudeCode)
            .accounts
            .iter()
            .any(|login| login.name == "work")
    );

    let reply = s.request(Request::AccountsVerify).await;

    assert!(
        matches!(&reply, Err(error) if error.code == ErrorCode::Internal),
        "{reply:?}"
    );
}
