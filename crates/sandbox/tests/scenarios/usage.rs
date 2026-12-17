//! Reading usage sparingly, where each reading in the snapshot came from, and logins the service no
//! longer accepts.

use hotswap_core::model::{App, Service};
use hotswap_core::service::CallError;
use hotswap_core::usage::cache::{self, Freshness, Read};
use hotswap_core::usage::{FableAllowance, UsageReport, Window};
use hotswap_protocol::accounts::{AccountEntry, SignedOutReason, Status, Usage, UsageSource};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_sandbox::{Scenario, entry};
use jiff::{SignedDuration, Timestamp};

use crate::secs;

/// The account's entry in the list of one app.
async fn row(s: &mut Scenario, app: App, account: &str) -> AccountEntry {
    let accounts = s.list(Some(app)).await;
    entry(&accounts, app, account).clone()
}

/// The percentages of a reading's windows, or `None` without a reading.
fn used(account: &AccountEntry) -> Option<Vec<f64>> {
    match &account.usage {
        Usage::Known(usage) => Some(usage.windows.iter().map(|window| window.used_percent).collect()),
        _ => None,
    }
}

/// Where a reading came from, and when the service gave it.
fn source(account: &AccountEntry) -> Option<(UsageSource, Timestamp)> {
    match &account.usage {
        Usage::Known(usage) => Some((usage.source, usage.read_at.into())),
        _ => None,
    }
}

fn signed_out(account: &AccountEntry) -> Option<SignedOutReason> {
    account.signed_out.as_ref().map(|mark| mark.reason)
}

#[tokio::test]
async fn a_reading_under_20_seconds_old_is_reused() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.list(None).await;
    s.advance(secs(19)).await;
    s.list(None).await;
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 1);
    s.advance(secs(1)).await;
    s.list(None).await;
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 2);
}

#[tokio::test]
async fn a_reused_or_standing_in_reading_keeps_the_time_the_service_gave_it() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    let usage = s.world.usage(30.0, 40.0);
    s.world.set_usage(Service::Anthropic, "work", Ok(usage));
    let first = row(&mut s, App::ClaudeCode, "work").await;
    let read_at = s.world.now();
    assert_eq!(source(&first), Some((UsageSource::Fresh, read_at)));
    let taken = cache::Reading {
        report: UsageReport {
            usage,
            ..UsageReport::default()
        },
        at: read_at,
    };
    let cached = |s: &Scenario, freshness| {
        s.engine().state().accounts[0].logins[&App::ClaudeCode]
            .usage
            .lookup(freshness, s.world.now())
    };

    s.advance(secs(10)).await;
    let reused = row(&mut s, App::ClaudeCode, "work").await;
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 1);
    assert_eq!(cached(&s, Freshness::Recent), Some(Read::Reused(taken.clone())));
    assert_eq!(source(&reused), Some((UsageSource::Recent, read_at)));

    s.world.queue_usage(
        Service::Anthropic,
        "work",
        [Err(CallError::RateLimited {
            retry_after: Some(secs(300)),
        })],
    );
    s.advance(secs(30)).await;
    let standing_in = row(&mut s, App::ClaudeCode, "work").await;
    assert_eq!(cached(&s, Freshness::Fresh), Some(Read::StandIn(taken)));
    assert_eq!(source(&standing_in), Some((UsageSource::StandIn, read_at)));
    assert_eq!(used(&standing_in), Some(vec![30.0, 40.0]));
    let Usage::Known(known) = &standing_in.usage else {
        panic!("expected a reading");
    };
    assert_eq!(known.rate_limited_until, Some((s.world.now() + secs(300)).into()));
}

#[tokio::test]
async fn fables_allowance_shows_beside_the_reading_and_never_makes_an_account_out() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    let fable = FableAllowance {
        window: Window {
            used_percent: 100.0,
            resets_at: Some(s.world.now() + SignedDuration::from_hours(48)),
        },
        share_of_weekly: Some(50.0),
    };
    s.world.set_fable(Service::Anthropic, "work", Some(fable));

    let work = row(&mut s, App::ClaudeCode, "work").await;
    let Usage::Known(known) = &work.usage else {
        panic!("expected a reading");
    };
    assert_eq!(known.status, Status::Ready);
    let shown = known.fable.as_ref().expect("Fable's allowance");
    assert_eq!(
        (shown.used_percent, shown.out, shown.share_of_weekly_percent),
        (100.0, true, Some(50.0))
    );
    let personal = row(&mut s, App::ClaudeCode, "personal").await;
    assert!(matches!(&personal.usage, Usage::Known(known) if known.fable.is_none()));

    s.next(App::ClaudeCode).await.unwrap();
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("work"));
}

#[tokio::test]
async fn without_a_refresh_the_snapshot_reads_nothing_and_shows_the_readings_hotswap_has() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.set_used(Service::Anthropic, "work", 30.0, 40.0);
    s.list(None).await;
    let read_at = s.world.now();
    let calls = s.world.usage_calls(Service::Anthropic, "work");
    let listed = async |s: &mut Scenario| {
        let list = Request::AccountsList {
            apps: None,
            refresh: false,
            environment: None,
        };
        match s.request(list).await {
            Ok(Outcome::Accounts { accounts }) => entry(&accounts, App::ClaudeCode, "work").clone(),
            other => panic!("expected the accounts, got {other:?}"),
        }
    };

    s.advance(secs(5)).await;
    assert_eq!(source(&listed(&mut s).await), Some((UsageSource::Recent, read_at)));
    s.advance(SignedDuration::from_mins(2)).await;
    let older = listed(&mut s).await;
    assert_eq!(source(&older), Some((UsageSource::StandIn, read_at)));
    assert_eq!(used(&older), Some(vec![30.0, 40.0]));
    s.advance(SignedDuration::from_mins(10)).await;
    assert_eq!(
        listed(&mut s).await.usage,
        Usage::Unknown {
            rate_limited_until: None
        }
    );
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), calls);
}

#[tokio::test]
async fn list_reads_every_app_and_shows_each_reading() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    s.world.add_account(Service::OpenAi, "personal");
    s.sign_in(App::Codex, "personal").await;
    s.world.set_used(Service::Anthropic, "work", 30.0, 40.0);
    s.world.set_used(Service::OpenAi, "personal", 50.0, 60.0);
    let accounts = s.list(None).await;
    let work = entry(&accounts, App::ClaudeCode, "work");
    let personal = entry(&accounts, App::Codex, "personal");
    assert_eq!(used(work), Some(vec![30.0, 40.0]));
    assert_eq!(source(work).map(|(source, _)| source), Some(UsageSource::Fresh));
    assert_eq!(used(personal), Some(vec![50.0, 60.0]));
    assert!(personal.in_use);
}

#[tokio::test]
async fn during_a_rate_limit_no_call_goes_out_and_a_recent_reading_stands_in() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.set_used(Service::Anthropic, "work", 30.0, 40.0);
    let first = used(&row(&mut s, App::ClaudeCode, "work").await);
    s.advance(secs(30)).await;
    s.world.queue_usage(
        Service::Anthropic,
        "work",
        [Err(CallError::RateLimited {
            retry_after: Some(SignedDuration::from_mins(15)),
        })],
    );
    assert_eq!(used(&row(&mut s, App::ClaudeCode, "work").await), first);
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 2);
    assert_eq!(
        s.log_count("claude-code: usage for work is rate-limited until 12:16 PM"),
        1
    );

    s.advance(SignedDuration::from_mins(5)).await;
    assert!(used(&row(&mut s, App::ClaudeCode, "work").await).is_some());
    s.advance(SignedDuration::from_mins(5)).await;
    let unknown = row(&mut s, App::ClaudeCode, "work").await;
    assert_eq!(used(&unknown), None);
    assert_eq!(signed_out(&unknown), None);
    assert!(
        matches!(
            unknown.usage,
            Usage::Unknown {
                rate_limited_until: Some(_)
            }
        ),
        "the snapshot says until when the service asked hotswap not to call"
    );
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 2);

    s.advance(SignedDuration::from_mins(6)).await;
    assert!(used(&row(&mut s, App::ClaudeCode, "work").await).is_some());
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 3);
}

#[tokio::test]
async fn a_rate_limit_without_retry_after_lasts_five_minutes() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.queue_usage(
        Service::Anthropic,
        "work",
        [Err(CallError::RateLimited { retry_after: None })],
    );
    s.list(None).await;
    s.advance(secs(299)).await;
    s.list(None).await;
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 1);
    s.advance(secs(1)).await;
    s.list(None).await;
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 2);
}

#[tokio::test]
async fn a_failed_read_is_tried_once_more_after_2_seconds() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world
        .queue_usage(Service::Anthropic, "work", [Err(CallError::Timeout)]);
    let before = s.world.now();
    assert!(used(&row(&mut s, App::ClaudeCode, "work").await).is_some());
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 2);
    assert_eq!(s.world.now().duration_since(before), secs(2));
}

#[tokio::test]
async fn list_reads_all_accounts_across_both_services_in_parallel() {
    let mut s = Scenario::new();
    let apps = [App::ClaudeCode, App::Codex];
    let accounts = ["work", "personal"];
    for app in apps {
        for name in accounts {
            s.world.add_account(app.service(), name);
            s.sign_in(app, name).await;
        }
    }
    s.advance(secs(20)).await;
    for app in apps {
        s.world.forget_usage_calls(app.service());
        for name in accounts {
            s.world.queue_usage(app.service(), name, [Err(CallError::Timeout)]);
        }
    }

    // Each read waits two seconds before retrying. On the fake clock they must all share that wait.
    let before = s.world.now();
    let listed = s.list(None).await;
    assert_eq!(s.world.now().duration_since(before), secs(2));
    for app in apps {
        for name in accounts {
            assert_eq!(s.world.usage_calls(app.service(), name), 2);
            assert!(matches!(
                source(entry(&listed, app, name)),
                Some((UsageSource::Fresh, _))
            ));
        }
    }
}

#[tokio::test]
async fn a_read_that_fails_twice_is_logged_and_falls_back_to_the_last_reading() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.list(None).await;
    s.advance(SignedDuration::from_mins(1)).await;
    s.world.queue_usage(
        Service::Anthropic,
        "work",
        [Err(CallError::Status(502)), Err(CallError::Status(502))],
    );
    let work = row(&mut s, App::ClaudeCode, "work").await;
    assert_eq!(source(&work).map(|(source, _)| source), Some(UsageSource::StandIn));
    assert_eq!(
        s.log_count("claude-code: couldn't read usage for work: the service answered 502"),
        1
    );
}

#[tokio::test]
async fn readings_survive_a_restart() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.list(None).await;
    let mut s = s.restart();
    s.list(None).await;
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 1);
}

#[tokio::test]
async fn each_claude_app_reads_with_its_own_login() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    s.sign_in(App::ClaudeDesktop, "work").await;
    s.advance(secs(20)).await;
    s.world.queue_usage(
        Service::Anthropic,
        "work",
        [Ok(s.world.usage(10.0, 10.0)), Ok(s.world.usage(85.0, 10.0))],
    );
    let accounts = s.list(None).await;
    assert_eq!(used(entry(&accounts, App::ClaudeCode, "work")), Some(vec![10.0, 10.0]));
    assert_eq!(
        used(entry(&accounts, App::ClaudeDesktop, "work")),
        Some(vec![85.0, 10.0])
    );
    // One read when the desktop login was saved, then one per app.
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), 3);
}

#[tokio::test]
async fn a_rejected_login_is_marked_signed_out_and_logged_once() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.revoke(Service::Anthropic, "work");
    let work = row(&mut s, App::ClaudeCode, "work").await;
    assert_eq!(signed_out(&work), Some(SignedOutReason::Rejected));
    assert_eq!(work.signed_out.map(|mark| mark.message).as_deref(), Some("signed out"));
    s.advance(secs(30)).await;
    assert_eq!(
        signed_out(&row(&mut s, App::ClaudeCode, "work").await),
        Some(SignedOutReason::Rejected)
    );
    assert_eq!(
        s.log_count(
            "claude-code: work is signed out (Anthropic rejected it); sign in again with hotswap claude-code login"
        ),
        1
    );
}

#[tokio::test]
async fn a_signed_out_mark_is_cleared_by_a_live_read_but_not_by_a_cached_one() {
    let mut s = Scenario::two(App::Codex).await;
    s.list(None).await;
    // Logging out of Codex leaves no login; the account last seen active is the one that logged out.
    s.world.log_out(App::Codex);
    s.login_file_changed(App::Codex).await;
    assert_eq!(
        s.log_count("codex: personal is signed out (logged out); sign in again with hotswap codex login"),
        1
    );
    assert_eq!(
        signed_out(&row(&mut s, App::Codex, "personal").await),
        Some(SignedOutReason::LoggedOut)
    );

    s.advance(secs(20)).await;
    let personal = row(&mut s, App::Codex, "personal").await;
    assert_eq!(signed_out(&personal), None, "{personal:?}");
    assert_eq!(source(&personal).map(|(source, _)| source), Some(UsageSource::Fresh));
}

#[tokio::test]
async fn a_claude_code_logout_marks_the_account_whose_session_ended() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.revoke(Service::Anthropic, "personal");
    s.world.log_out(App::ClaudeCode);
    s.login_file_changed(App::ClaudeCode).await;
    let state = &s.engine().state().accounts;
    assert!(state[0].logins[&App::ClaudeCode].meta.signed_out.is_none());
    assert!(state[1].logins[&App::ClaudeCode].meta.signed_out.is_some());
}

#[tokio::test]
async fn a_signed_out_account_is_skipped_by_next() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work", "spare", "personal"]).await;
    s.world.set_used(Service::Anthropic, "work", 0.0, 0.0);
    s.world.set_used(Service::Anthropic, "spare", 50.0, 50.0);
    s.world.revoke(Service::Anthropic, "work");
    let reply = s.next(App::ClaudeCode).await;
    assert!(
        matches!(reply, Ok(Outcome::Switched { ref account, .. }) if account.name == "spare"),
        "{reply:?}"
    );
}

#[tokio::test]
async fn a_desktop_login_with_no_unexpired_token_reads_as_unknown() {
    let mut s = Scenario::two(App::ClaudeDesktop).await;
    let calls = s.world.usage_calls(Service::Anthropic, "work");
    s.advance(SignedDuration::from_hours(9)).await;
    let work = row(&mut s, App::ClaudeDesktop, "work").await;
    assert_eq!(used(&work), None);
    assert_eq!(signed_out(&work), None);
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), calls);
}
