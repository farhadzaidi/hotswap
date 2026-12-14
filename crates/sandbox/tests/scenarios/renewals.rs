//! Renewing saved `claude-code` logins before their refresh tokens expire: one timer at the earliest time a
//! login comes due, never the login the app uses, and what a refused or a failed renewal leaves.

use hotswap_core::model::{App, LoginMeta, Service};
use hotswap_core::service::CallError;
use hotswap_protocol::accounts::SignedOutReason;
use hotswap_sandbox::{REFRESH_LIFETIME, Scenario, entry};
use jiff::{SignedDuration, Timestamp};

const CODE: App = App::ClaudeCode;
const ANTHROPIC: Service = Service::Anthropic;

fn days(days: i64) -> SignedDuration {
    SignedDuration::from_hours(days * 24)
}

/// What the engine remembers about the account's saved `claude-code` login, which must be there: a missing
/// login would make every cleared mark look cleared.
fn meta(s: &Scenario, handle: &str) -> LoginMeta {
    let accounts = &s.engine().state().accounts;
    let saved = accounts.iter().find(|saved| saved.account.name.to_string() == handle);
    let Some(login) = saved.and_then(|saved| saved.logins.get(&CODE)) else {
        panic!("{handle} has no saved claude-code login");
    };
    login.meta.clone()
}

/// Lets time pass until `by` after `work`'s renewal comes due, 5 days before its refresh token expires, and
/// returns when it came due.
async fn until_work_is_due(s: &mut Scenario, by: SignedDuration) -> Timestamp {
    let expires_at = meta(s, "work").expires_at;
    assert!(expires_at.is_some(), "work's login has an expiry");
    let due = expires_at.map_or(s.world.now(), |at| at - days(5));
    s.advance(due.duration_since(s.world.now()) + by).await;
    due
}

#[tokio::test]
async fn a_saved_login_is_renewed_five_days_before_it_expires_and_the_active_one_never_is() {
    let mut s = Scenario::two(CODE).await;
    let work = s.world.saved_login(CODE, "work").unwrap();
    let personal = s.world.saved_login(CODE, "personal").unwrap();
    until_work_is_due(&mut s, -SignedDuration::from_secs(1)).await;
    assert!(s.world.saved_login(CODE, "work").unwrap().same_as(&work));

    s.advance(SignedDuration::from_secs(1)).await;

    assert!(s.logged_line("claude-code: renewed work's login before it expires"));
    assert!(!s.world.saved_login(CODE, "work").unwrap().same_as(&work));
    assert_eq!(meta(&s, "work").expires_at, Some(s.world.now() + REFRESH_LIFETIME));
    assert!(s.world.saved_login(CODE, "personal").unwrap().same_as(&personal));
    assert!(!s.logged_text("renewed personal's login"));
}

#[tokio::test]
async fn a_login_the_app_may_use_is_not_renewed_while_the_apps_login_cannot_be_read() {
    let mut s = Scenario::two(CODE).await;
    // The app moved to work's login by itself, with account details that can't be read.
    let mut moved = s.world.saved_login(CODE, "work").unwrap();
    moved.insert("account", b"{".to_vec());
    s.world.set_active_login(CODE, moved);
    let work = s.world.saved_login(CODE, "work").unwrap();

    until_work_is_due(&mut s, SignedDuration::ZERO).await;

    assert!(s.world.saved_login(CODE, "work").unwrap().same_as(&work));
    assert!(!s.logged_text("renewed work's login"));
}

#[tokio::test]
async fn a_renewal_the_token_endpoint_refuses_marks_the_login_expired() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_renewal(ANTHROPIC, "work", Some(CallError::Status(400)));

    until_work_is_due(&mut s, SignedDuration::ZERO).await;

    let accounts = s.list(Some(CODE)).await;
    let mark = entry(&accounts, CODE, "work").signed_out.clone().unwrap();
    assert_eq!(mark.reason, SignedOutReason::Expired);
    assert!(
        s.logged_line("claude-code: work is signed out (login expired); sign in again with hotswap claude-code login")
    );
}

#[tokio::test]
async fn a_renewal_that_fails_on_the_server_is_tried_again_a_day_later() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_renewal(ANTHROPIC, "work", Some(CallError::Status(503)));

    let due = until_work_is_due(&mut s, SignedDuration::ZERO).await;

    // Only the expiry, once near, is the user's concern: doctor's warning about it gives the reason.
    assert!(!s.logged_text("couldn't renew"));
    let failed = meta(&s, "work").renewal_failed.unwrap();
    assert_eq!(failed.at, due);
    assert_eq!(meta(&s, "work").signed_out, None);
    s.world.set_renewal(ANTHROPIC, "work", None);
    s.advance(days(1) - SignedDuration::from_secs(1)).await;
    assert!(!s.logged_text("renewed work's login"));

    s.advance(SignedDuration::from_secs(1)).await;

    assert!(s.logged_line("claude-code: renewed work's login before it expires"));
    assert_eq!(meta(&s, "work").renewal_failed, None);
}

#[tokio::test]
async fn a_renewal_for_a_usage_read_records_the_new_expiry_and_clears_an_earlier_failure() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_renewal(ANTHROPIC, "work", Some(CallError::Status(503)));
    until_work_is_due(&mut s, SignedDuration::ZERO).await;
    assert!(meta(&s, "work").renewal_failed.is_some());
    s.world.set_renewal(ANTHROPIC, "work", None);
    // The renewal stands even when the call it was for fails.
    s.world.set_usage(ANTHROPIC, "work", Err(CallError::Status(500)));
    let renewed_at = s.world.now();

    s.list(Some(CODE)).await;

    let work = meta(&s, "work");
    assert_eq!(work.renewal_failed, None);
    assert_eq!(work.expires_at, Some(renewed_at + REFRESH_LIFETIME));
}

#[tokio::test]
async fn a_renewal_for_a_usage_read_that_names_no_expiry_drops_the_old_one() {
    let mut s = Scenario::two(CODE).await;
    assert!(meta(&s, "work").expires_at.is_some());
    let before = s.world.saved_login(CODE, "work").unwrap();
    s.world.hide_refresh_expiry();
    s.advance(SignedDuration::from_hours(9)).await;

    s.list(Some(CODE)).await;

    assert_eq!(meta(&s, "work").expires_at, None);
    assert!(!s.world.saved_login(CODE, "work").unwrap().same_as(&before));
}

#[tokio::test]
async fn a_failed_renewal_shows_in_the_list_for_doctor() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_renewal(ANTHROPIC, "work", Some(CallError::Status(503)));
    let due = until_work_is_due(&mut s, SignedDuration::ZERO).await;

    let accounts = s.list(Some(CODE)).await;

    let failed = entry(&accounts, CODE, "work").renewal_failed.clone().unwrap();
    assert_eq!(Timestamp::from(failed.at), due);
    assert_eq!(failed.reason, "couldn't renew the login: the service answered 503");
}
