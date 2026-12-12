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

/// What the engine remembers about the account's saved `claude-code` login.
fn meta(s: &Scenario, handle: &str) -> LoginMeta {
    let accounts = &s.engine().state().accounts;
    let saved = accounts.iter().find(|saved| saved.account.name.to_string() == handle);
    saved
        .and_then(|saved| saved.logins.get(&CODE))
        .map(|login| login.meta.clone())
        .unwrap_or_default()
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
async fn a_renewal_the_token_endpoint_refuses_marks_the_login_expired() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_renewal(ANTHROPIC, "work", Some(CallError::Status(400)));

    until_work_is_due(&mut s, SignedDuration::ZERO).await;

    let accounts = s.list(Some(CODE)).await;
    let mark = entry(&accounts, CODE, "work").signed_out.clone().unwrap();
    assert_eq!(mark.reason, SignedOutReason::Expired);
    assert!(s.logged_line(
        "claude-code: work is signed out (login expired); sign in to it again with hotswap claude-code login"
    ));
}

#[tokio::test]
async fn a_renewal_that_fails_on_the_server_is_tried_again_a_day_later() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_renewal(ANTHROPIC, "work", Some(CallError::Status(503)));

    let due = until_work_is_due(&mut s, SignedDuration::ZERO).await;

    assert!(s.logged_line(
        "claude-code: couldn't renew work's login (couldn't renew the login: the service answered 503); hotswap \
         tries again tomorrow"
    ));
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
async fn a_failed_renewal_shows_in_the_list_for_doctor() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_renewal(ANTHROPIC, "work", Some(CallError::Status(503)));
    let due = until_work_is_due(&mut s, SignedDuration::ZERO).await;

    let accounts = s.list(Some(CODE)).await;

    let failed = entry(&accounts, CODE, "work").renewal_failed.clone().unwrap();
    assert_eq!(Timestamp::from(failed.at), due);
    assert_eq!(failed.reason, "couldn't renew the login: the service answered 503");
}
