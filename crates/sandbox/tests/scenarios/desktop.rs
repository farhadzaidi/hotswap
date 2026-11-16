//! The Claude desktop app: its chat being signed out, and how its tokens read usage.

use hotswap_core::model::{App, Service};
use hotswap_protocol::accounts::{self as api, ActiveAccount, AppEntry, SignedOutReason};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_sandbox::{Scenario, entry};
use jiff::SignedDuration;

const DESKTOP: App = App::ClaudeDesktop;

/// The desktop app's entry, as `list` reads it.
async fn listed(s: &mut Scenario) -> AppEntry {
    s.list(Some(DESKTOP)).await.apps.remove(0)
}

/// The desktop app's entry, as `doctor` reads it: no usage read.
async fn doctors(s: &mut Scenario) -> AppEntry {
    let list = Request::AccountsList {
        apps: None,
        refresh: false,
        environment: None,
    };
    let Ok(Outcome::Accounts { accounts }) = s.request(list).await else {
        panic!("expected the accounts");
    };
    match accounts
        .apps
        .into_iter()
        .find(|entry| entry.app == api::App::from(DESKTOP))
    {
        Some(entry) => entry,
        None => panic!("the snapshot has no desktop app"),
    }
}

#[tokio::test]
async fn a_closed_app_whose_cookies_hold_no_session_has_its_chat_signed_out() {
    let mut s = Scenario::two(DESKTOP).await;
    s.world.set_chat_session(false);

    assert!(listed(&mut s).await.chat_signed_out);
    assert!(doctors(&mut s).await.chat_signed_out);

    s.world.set_chat_session(true);
    assert!(!listed(&mut s).await.chat_signed_out);
    assert!(!doctors(&mut s).await.chat_signed_out);
}

#[tokio::test]
async fn a_running_app_may_hold_its_session_in_memory_so_its_chat_counts_as_signed_in() {
    let mut s = Scenario::two(DESKTOP).await;
    s.world.set_chat_session(false);
    s.world.open_app(DESKTOP);

    assert!(!listed(&mut s).await.chat_signed_out);
    assert!(!doctors(&mut s).await.chat_signed_out);
}

#[tokio::test]
async fn an_app_with_no_login_is_not_logged_in_and_its_chat_is_not_signed_out() {
    let mut s = Scenario::new();
    s.world.set_chat_session(false);

    let entry = listed(&mut s).await;
    assert_eq!(entry.active, ActiveAccount::None);
    assert!(!entry.chat_signed_out);
    assert_eq!(entry.accounts, []);
}

#[tokio::test]
async fn a_desktop_login_whose_every_token_is_rejected_is_signed_out() {
    let mut s = Scenario::two(DESKTOP).await;
    s.world.revoke(Service::Anthropic, "work");
    s.advance(SignedDuration::from_secs(20)).await;

    let accounts = s.list(Some(DESKTOP)).await;
    let work = entry(&accounts, DESKTOP, "work");
    let mark = work.signed_out.as_ref().unwrap();
    assert_eq!(mark.reason, SignedOutReason::Rejected);
    assert_eq!(mark.message, "signed out");
}
