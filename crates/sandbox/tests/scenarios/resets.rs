//! Banked resets: how the snapshot shows them, how a spend goes out, each refusal before one does, and what
//! follows a spend: a switch off an account that is out, waits that end, and Codex threads that continue.

use hotswap_core::model::{App, Service};
use hotswap_core::output::messages;
use hotswap_core::service::CallError;
use hotswap_core::usage::cache::Freshness;
use hotswap_core::usage::resets::{Grant, Resets, SpendAnswer};
use hotswap_engine::ports::{Ports, Vault};
use hotswap_protocol::accounts::{self as api, AccountEntry, AfterReset, Usage};
use hotswap_protocol::error::{ErrorCode, ErrorDetails};
use hotswap_protocol::event::{Event, SwitchTrigger};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::{AccountRef, Request};
use hotswap_protocol::settings::AutoSwapSetting;
use hotswap_sandbox::{
    FakePorts, REFRESH_LIFETIME, Reply, Scenario, Verdict, by_name, codex_stop, entry, environment, key, name,
    stop_failure,
};
use jiff::SignedDuration;
use serde_json::Value;

use crate::{continued_threads, out_until, secs};

/// A grant of `count` resets of the service's type that clears both windows, usable now.
fn grant(id: &str, service_type: &str, count: u32) -> Grant {
    Grant {
        id: id.to_owned(),
        service_type: Some(service_type.to_owned()),
        clears: vec!["five_hour".into(), "seven_day".into()],
        count,
        usable_now: Some(true),
        ..Grant::default()
    }
}

fn blocked(grant: Grant, reason: &str) -> Grant {
    Grant {
        usable_now: Some(false),
        unavailable_reason: Some(reason.to_owned()),
        ..grant
    }
}

/// A Codex credit, whose usability the service gives only for the whole account.
fn credit(id: &str) -> Grant {
    Grant {
        usable_now: None,
        clears: vec![],
        ..grant(id, "codex_rate_limits", 1)
    }
}

/// No spend was asked for.
const NONE: [&str; 0] = [];

/// A thread ID as Codex names one, which a rollout's file name carries, so the rollout watch finds its limit.
const ROLLOUT_THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";

fn resets(grants: Vec<Grant>) -> Resets {
    Resets {
        grants,
        usable_count: None,
    }
}

/// A spend of the reset with `id`, or, without one, of whatever the daemon takes when a request names nothing.
fn reset(app: Option<App>, account: &str, id: Option<&str>) -> Request {
    Request::AccountsReset {
        app: app.map(api::App::from),
        account: by_name(account),
        kind: None,
        reset_id: id.map(str::to_owned),
        environment: None,
    }
}

/// A spend of a reset of `kind`.
fn reset_of(app: App, account: &str, kind: api::ResetKind) -> Request {
    Request::AccountsReset {
        app: Some(app.into()),
        account: by_name(account),
        kind: Some(kind),
        reset_id: None,
        environment: None,
    }
}

/// The error code a refused request got.
fn refused(reply: &Reply) -> ErrorCode {
    match reply {
        Err(error) => error.code,
        Ok(outcome) => panic!("expected a refusal, got {outcome:?}"),
    }
}

fn known_resets(account: &AccountEntry) -> Option<api::Resets> {
    match &account.usage {
        Usage::Known(usage) => usage.resets.clone(),
        other => panic!("expected a reading, got {other:?}"),
    }
}

/// Claude Code with `work` and `personal` saved, `personal` active, and `work` holding a full reset.
async fn claude_code() -> Scenario {
    let s = Scenario::two(App::ClaudeCode).await;
    s.world
        .set_resets(Service::Anthropic, "work", Some(resets(vec![grant("g1", "full", 1)])));
    s
}

#[tokio::test]
async fn the_snapshot_shows_each_accounts_resets_and_none_when_they_cant_be_read() {
    let mut s = claude_code().await;
    s.world.set_resets(
        Service::Anthropic,
        "work",
        Some(resets(vec![
            grant("g1", "full", 1),
            blocked(
                Grant {
                    gives_back_weekly: true,
                    ..grant("g2", "full", 3)
                },
                "cooldown",
            ),
        ])),
    );
    let accounts = s.list(None).await;
    let work = known_resets(entry(&accounts, App::ClaudeCode, "work")).unwrap();
    assert_eq!((work.count, work.usable_count), (4, 1));
    assert_eq!(
        work.kinds
            .iter()
            .map(|kind| (kind.kind, kind.count, kind.usable_count))
            .collect::<Vec<_>>(),
        [(api::ResetKind::Full, 1, 1), (api::ResetKind::Fable, 3, 0)]
    );
    assert_eq!(work.kinds[1].reasons, [api::UnusableReason::Cooldown]);
    assert_eq!(known_resets(entry(&accounts, App::ClaudeCode, "personal")), None);
}

#[tokio::test]
async fn a_reset_is_spent_once_with_the_accounts_own_login_and_the_list_reads_it_again() {
    let mut s = claude_code().await;
    s.world.set_used(Service::Anthropic, "work", 100.0, 40.0);

    let reply = s.request(reset(Some(App::ClaudeCode), "work", None)).await;

    let Ok(Outcome::ResetSpent {
        app,
        account,
        reset,
        cleared,
        windows_reset,
        active,
        waits_ended,
        threads_continuing,
    }) = reply
    else {
        panic!("expected a spend, got {reply:?}");
    };
    // `personal`, the active account, has room, so the app stays on it, and nothing waited.
    assert!(
        matches!(&active, AfterReset::Banked { on: Some(on) } if on.name == "personal"),
        "{active:?}"
    );
    assert_eq!((waits_ended, threads_continuing), (0, 0));
    assert_eq!(app, api::App::ClaudeCode);
    assert_eq!(
        reset,
        api::SpentReset {
            id: "g1".into(),
            kind: api::ResetKind::Full,
        }
    );
    assert_eq!(cleared, ["five_hour", "seven_day"]);
    assert_eq!(windows_reset, None);
    assert_eq!(s.world.spends(Service::Anthropic, "work"), ["g1"]);
    // The answer reads the account again, and the fake spent its only reset.
    assert_eq!(known_resets(&account).map(|resets| resets.count), Some(0));
    assert!(
        s.world
            .log_lines()
            .iter()
            .any(|line| line.ends_with("claude-code: spent a banked reset (g1) on work")),
        "{:?}",
        s.world.log_lines()
    );
}

#[tokio::test]
async fn a_renewal_between_the_fresh_read_and_the_spend_is_recorded_even_if_the_spend_fails() {
    let mut s = claude_code().await;
    let app = App::ClaudeCode;
    let service = Service::Anthropic;
    let mut login = s.world.saved_login(app, "work").unwrap();
    let mut oauth: Value = serde_json::from_slice(login.get("oauth").unwrap()).unwrap();
    // The access token enters Claude Code's 60-second renewal window during the usage retry.
    oauth["expiresAt"] = (s.world.now() + secs(61)).as_millisecond().into();
    login.insert("oauth", serde_json::to_vec(&oauth).unwrap());
    FakePorts::new(&s.world)
        .vault()
        .put(app, &key(service, "work"), &login)
        .await
        .unwrap();
    s.world.queue_usage(service, "work", [Err(CallError::Status(503))]);
    s.world.answer_spends(service, "work", Err(CallError::Timeout));
    let renewed_at = s.world.now() + secs(2);

    let reply = s.request(reset(Some(app), "work", None)).await;

    assert_eq!(refused(&reply), ErrorCode::ResetFailed);
    assert_eq!(s.world.usage_calls(service, "work"), 2);
    assert_eq!(s.world.spends(service, "work"), ["g1"]);
    assert!(!s.world.saved_login(app, "work").unwrap().same_as(&login));
    let Ok(Outcome::Accounts { accounts }) = s
        .request(Request::AccountsList {
            apps: Some(vec![app.into()]),
            refresh: false,
            environment: None,
        })
        .await
    else {
        panic!("expected the accounts");
    };
    assert_eq!(
        entry(&accounts, app, "work").expires_at,
        Some((renewed_at + REFRESH_LIFETIME).into())
    );
}

#[tokio::test]
async fn a_request_that_names_nothing_spends_the_usable_full_reset_that_expires_first() {
    let mut s = claude_code().await;
    let now = s.world.now();
    let ending = |grant: Grant, hours| Grant {
        ends_at: Some(now + SignedDuration::from_hours(hours)),
        ..grant
    };
    s.world.set_resets(
        Service::Anthropic,
        "work",
        Some(resets(vec![
            grant("never", "full", 1),
            ending(blocked(grant("blocked", "full", 1), "cooldown"), 1),
            ending(grant("late", "full", 1), 48),
            ending(grant("soon", "session", 1), 24),
        ])),
    );
    assert!(s.request(reset(Some(App::ClaudeCode), "work", None)).await.is_ok());
    assert_eq!(s.world.spends(Service::Anthropic, "work"), ["late"]);
    let five_hour = reset_of(App::ClaudeCode, "work", api::ResetKind::FiveHour);
    assert!(s.request(five_hour).await.is_ok());
    assert!(
        s.request(reset(Some(App::ClaudeCode), "work", Some("never")))
            .await
            .is_ok()
    );
    assert_eq!(s.world.spends(Service::Anthropic, "work"), ["late", "soon", "never"]);
}

#[tokio::test]
async fn a_fable_reset_is_spent_only_when_a_request_names_it() {
    let mut s = claude_code().await;
    let fable = Grant {
        gives_back_weekly: true,
        ..grant("g_fable", "full", 3)
    };
    s.world
        .set_resets(Service::Anthropic, "work", Some(resets(vec![fable])));
    for request in [
        reset(Some(App::ClaudeCode), "work", None),
        reset_of(App::ClaudeCode, "work", api::ResetKind::Full),
    ] {
        let error = s.request(request).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::NoSuchReset);
        assert_eq!(error.message, "work has no full reset");
        let Some(ErrorDetails::NoSuchReset { kind, reset_id, resets }) = error.details else {
            panic!("expected the account's resets, got {:?}", error.details);
        };
        assert_eq!((kind, reset_id), (Some(api::ResetKind::Full), None));
        assert_eq!(resets.kinds[0].kind, api::ResetKind::Fable);
    }
    assert_eq!(s.world.spends(Service::Anthropic, "work"), NONE);

    let named = s
        .request(reset_of(App::ClaudeCode, "work", api::ResetKind::Fable))
        .await;
    assert!(
        matches!(&named, Ok(Outcome::ResetSpent { reset, .. }) if reset.kind == api::ResetKind::Fable),
        "{named:?}"
    );
    assert_eq!(s.world.spends(Service::Anthropic, "work"), ["g_fable"]);
}

#[tokio::test]
async fn a_request_that_names_both_a_kind_and_an_id_is_malformed() {
    let mut s = claude_code().await;
    let request = Request::AccountsReset {
        app: Some(api::App::ClaudeCode),
        account: by_name("work"),
        kind: Some(api::ResetKind::Full),
        reset_id: Some("g1".into()),
        environment: None,
    };
    let error = s.request(request).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest);
    assert_eq!(s.world.spends(Service::Anthropic, "work"), NONE);
}

#[tokio::test]
async fn a_spend_drops_the_accounts_readings_in_every_app_it_is_saved_on() {
    let mut s = claude_code().await;
    s.sign_in(App::ClaudeDesktop, "work").await;
    s.list(None).await;
    let cached = |s: &Scenario, app| {
        s.engine().state().accounts[0].logins[&app]
            .usage
            .lookup(Freshness::Recent, s.world.now())
    };
    assert!(cached(&s, App::ClaudeDesktop).is_some());

    assert!(s.request(reset(Some(App::ClaudeCode), "work", None)).await.is_ok());

    assert_eq!(cached(&s, App::ClaudeDesktop), None, "the desktop app reads it again");
    let calls = s.world.usage_calls(Service::Anthropic, "work");
    s.list(None).await;
    assert_eq!(s.world.usage_calls(Service::Anthropic, "work"), calls + 1);
}

#[tokio::test]
async fn nothing_is_sent_when_the_account_holds_no_resets_or_none_with_that_id() {
    let mut s = claude_code().await;
    s.world.set_resets(Service::Anthropic, "work", Some(resets(vec![])));
    let none = s.request(reset(Some(App::ClaudeCode), "work", None)).await;
    assert_eq!(refused(&none), ErrorCode::NoResets);
    assert_eq!(none.unwrap_err().message, "work has no banked resets");

    s.world
        .set_resets(Service::Anthropic, "work", Some(resets(vec![grant("g1", "full", 1)])));
    let unknown_id = s.request(reset(Some(App::ClaudeCode), "work", Some("g9"))).await;
    assert_eq!(refused(&unknown_id), ErrorCode::NoSuchReset);
    assert_eq!(unknown_id.unwrap_err().message, "work has no banked reset g9");
    assert_eq!(s.world.spends(Service::Anthropic, "work"), NONE);
}

#[tokio::test]
async fn nothing_is_sent_when_no_reset_can_be_used_now_and_the_refusal_says_why() {
    let mut s = claude_code().await;
    s.world.set_resets(
        Service::Anthropic,
        "work",
        Some(resets(vec![
            blocked(grant("g1", "full", 1), "cooldown"),
            blocked(grant("g2", "weekly", 1), "blocked_seven_day"),
        ])),
    );
    let full = s.request(reset(Some(App::ClaudeCode), "work", None)).await;
    let error = full.unwrap_err();
    assert_eq!(error.code, ErrorCode::ResetNotUsable);
    assert_eq!(
        error.message,
        "work's full reset can't be used now (usable in a few minutes)"
    );
    let Some(ErrorDetails::ResetNotUsable { reasons, resets }) = error.details else {
        panic!("expected the reasons, got {:?}", error.details);
    };
    assert_eq!(reasons, [api::UnusableReason::Cooldown]);
    assert_eq!(resets.map(|resets| resets.count), Some(2));
    let named = s.request(reset(Some(App::ClaudeCode), "work", Some("g2"))).await;
    assert_eq!(
        named.unwrap_err().message,
        "work's reset g2 can't be used now (usable Tue 12 PM)"
    );
    assert_eq!(s.world.spends(Service::Anthropic, "work"), NONE);
}

#[tokio::test]
async fn nothing_is_sent_while_the_usage_or_the_resets_cant_be_read() {
    let mut s = claude_code().await;
    s.world.set_resets(Service::Anthropic, "work", None);
    let unknown = s.request(reset(Some(App::ClaudeCode), "work", None)).await;
    assert_eq!(refused(&unknown), ErrorCode::ResetsUnknown);

    s.world
        .set_resets(Service::Anthropic, "work", Some(resets(vec![grant("g1", "full", 1)])));
    s.world.queue_usage(
        Service::Anthropic,
        "work",
        [Err(CallError::Status(500)), Err(CallError::Status(500))],
    );
    let failing = s.request(reset(Some(App::ClaudeCode), "work", None)).await;
    assert_eq!(refused(&failing), ErrorCode::ResetsUnknown);

    // A rate limit leaves only the last reading, standing in, which a spend never trusts.
    s.world.queue_usage(
        Service::Anthropic,
        "work",
        [Err(CallError::RateLimited { retry_after: None })],
    );
    s.list(None).await;
    let limited = s.request(reset(Some(App::ClaudeCode), "work", None)).await;
    assert_eq!(refused(&limited), ErrorCode::ResetsUnknown);
    assert_eq!(s.world.spends(Service::Anthropic, "work"), NONE);
}

#[tokio::test]
async fn a_signed_out_login_spends_nothing() {
    let mut s = claude_code().await;
    s.world.revoke(Service::Anthropic, "work");
    let reply = s.request(reset(Some(App::ClaudeCode), "work", None)).await;
    assert_eq!(refused(&reply), ErrorCode::SignedOut);
    assert_eq!(s.world.spends(Service::Anthropic, "work"), NONE);
}

#[tokio::test]
async fn an_answer_that_spends_nothing_is_passed_on_and_never_retried() {
    let mut s = claude_code().await;
    s.world.answer_spends(
        Service::Anthropic,
        "work",
        Ok(SpendAnswer::Refused {
            answer: "not_limited".into(),
            reason: Some("not_limited".into()),
        }),
    );
    let reply = s.request(reset(Some(App::ClaudeCode), "work", None)).await;
    let error = reply.unwrap_err();
    assert_eq!(error.code, ErrorCode::ResetRefused);
    assert_eq!(
        error.details,
        Some(ErrorDetails::ResetRefused {
            answer: "not_limited".into(),
            reason: Some("not_limited".into()),
        })
    );
    assert_eq!(s.world.spends(Service::Anthropic, "work").len(), 1);
}

#[tokio::test]
async fn a_spend_that_fails_is_never_retried_and_says_it_may_have_happened() {
    let mut s = claude_code().await;
    s.world
        .answer_spends(Service::Anthropic, "work", Err(CallError::Timeout));
    let reply = s.request(reset(Some(App::ClaudeCode), "work", None)).await;
    let error = reply.unwrap_err();
    assert_eq!(error.code, ErrorCode::ResetFailed);
    assert!(error.message.contains("may have been spent"), "{}", error.message);
    assert_eq!(s.world.spends(Service::Anthropic, "work").len(), 1);
}

#[tokio::test]
async fn codex_spends_a_credit_even_when_the_account_says_none_applies_and_its_answer_decides() {
    let mut s = Scenario::two(App::Codex).await;
    s.world.set_resets(
        Service::OpenAi,
        "work",
        Some(Resets {
            grants: vec![credit("c1"), credit("c2")],
            usable_count: Some(0),
        }),
    );
    let reply = s.request(reset(Some(App::Codex), "work", Some("c2"))).await;
    assert!(
        matches!(&reply, Ok(Outcome::ResetSpent { windows_reset: Some(2), cleared, .. }) if cleared.is_empty()),
        "{reply:?}"
    );
    assert_eq!(s.world.spends(Service::OpenAi, "work"), ["c2"]);

    s.advance(secs(60)).await;
    s.world.answer_spends(
        Service::OpenAi,
        "work",
        Ok(SpendAnswer::Refused {
            answer: String::from("nothing_to_reset"),
            reason: None,
        }),
    );
    let refusal = s.request(reset(Some(App::Codex), "work", None)).await;
    assert_eq!(refused(&refusal), ErrorCode::ResetRefused);
    assert_eq!(s.world.spends(Service::OpenAi, "work"), ["c2", "c1"]);
}

#[tokio::test]
async fn without_an_app_the_account_finds_the_one_that_spends_its_resets() {
    let mut s = claude_code().await;
    s.sign_in(App::ClaudeDesktop, "work").await;
    assert!(s.request(reset(None, "work", None)).await.is_ok());
    assert_eq!(s.world.spends(Service::Anthropic, "work"), ["g1"]);

    let nobody = s.request(reset(None, "nobody", None)).await;
    assert_eq!(refused(&nobody), ErrorCode::NoSuchAccount);
}

#[tokio::test]
async fn a_name_saved_for_both_claude_code_and_codex_needs_the_app() {
    let mut s = claude_code().await;
    s.world.add_account(Service::OpenAi, "work");
    s.sign_in(App::Codex, "work").await;
    let reply = s.request(reset(None, "work", None)).await;
    let error = reply.unwrap_err();
    assert_eq!(error.code, ErrorCode::AmbiguousAccount);
    assert_eq!(error.message, "work is saved for claude-code and codex; name the app");
    assert_eq!(
        error.details,
        Some(ErrorDetails::AmbiguousAccount {
            apps: vec![api::App::ClaudeCode, api::App::Codex],
        })
    );
}

#[tokio::test]
async fn an_account_key_without_an_app_spends_with_its_service_when_names_match() {
    let mut s = claude_code().await;
    s.world.add_account(Service::OpenAi, "work");
    s.sign_in(App::Codex, "work").await;
    s.world
        .set_resets(Service::OpenAi, "work", Some(resets(vec![credit("c1")])));
    let request = Request::AccountsReset {
        app: None,
        account: AccountRef::Key(key(Service::OpenAi, "work").as_str().to_owned()),
        kind: None,
        reset_id: Some("c1".into()),
        environment: None,
    };

    let reply = s.request(request).await;

    assert!(
        matches!(
            reply,
            Ok(Outcome::ResetSpent {
                app: api::App::Codex,
                ..
            })
        ),
        "{reply:?}"
    );
    assert_eq!(s.world.spends(Service::OpenAi, "work"), ["c1"]);
    assert_eq!(s.world.spends(Service::Anthropic, "work"), NONE);
}

#[tokio::test]
async fn the_desktop_app_spends_no_resets_and_says_to_use_claude_code() {
    let mut s = Scenario::with_accounts(App::ClaudeDesktop, &["work"]).await;
    for request in [reset(Some(App::ClaudeDesktop), "work", None), reset(None, "work", None)] {
        let reply = s.request(request).await;
        let error = reply.unwrap_err();
        assert_eq!(error.code, ErrorCode::NotSupported);
        assert!(
            error.message.contains("spend them from claude-code"),
            "{}",
            error.message
        );
    }
}

#[tokio::test]
async fn a_setup_that_bypasses_the_saved_login_spends_nothing() {
    let mut s = claude_code().await;
    let request = Request::AccountsReset {
        app: Some(api::App::ClaudeCode),
        account: by_name("work"),
        kind: None,
        reset_id: None,
        environment: environment(&["ANTHROPIC_API_KEY"]),
    };
    assert_eq!(refused(&s.request(request).await), ErrorCode::SetupProblem);
    assert_eq!(s.world.spends(Service::Anthropic, "work"), NONE);
}

#[tokio::test]
async fn subscribers_hear_of_the_spend_and_get_the_apps_new_entry() {
    let mut s = claude_code().await;
    s.list(None).await;
    let mut subscription = s.subscribe(Some(&[App::ClaudeCode]), None).await;

    assert!(s.request(reset(Some(App::ClaudeCode), "work", None)).await.is_ok());

    let events: Vec<Event> = subscription
        .events()
        .into_iter()
        .map(|envelope| envelope.event)
        .collect();
    assert!(
        matches!(&events[0], Event::ResetSpent { account, reset, .. } if account.name == "work" && reset.id == "g1"),
        "{events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(event, Event::AppChanged { .. })),
        "{events:?}"
    );
}

/// What a spend did after it: the app's active account, the waits it ended, and the threads it continues.
fn followed(reply: &Reply) -> (&AfterReset, u32, u32) {
    match reply {
        Ok(Outcome::ResetSpent {
            active,
            waits_ended,
            threads_continuing,
            ..
        }) => (active, *waits_ended, *threads_continuing),
        other => panic!("expected a spend, got {other:?}"),
    }
}

#[tokio::test]
async fn a_spend_while_the_active_account_is_out_switches_to_the_account() {
    let mut s = claude_code().await;
    s.list(None).await;
    // Out only after the list read it, or the list's own reading would switch first, and past the reuse of
    // that reading, so the spend reads it again.
    out_until(&s, Service::Anthropic, "personal", SignedDuration::from_mins(90));
    s.advance(secs(21)).await;
    let mut subscription = s.subscribe(Some(&[App::ClaudeCode]), None).await;

    let reply = s.request(reset(Some(App::ClaudeCode), "work", None)).await;

    let (active, ..) = followed(&reply);
    assert!(
        matches!(active, AfterReset::Switched { from: Some(from), .. } if from.name == "personal"),
        "{active:?}"
    );
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("work"));
    let events: Vec<Event> = subscription
        .events()
        .into_iter()
        .map(|envelope| envelope.event)
        .collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            Event::Switched { to, trigger: SwitchTrigger::Command, .. } if to.name == "work"
        )),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_spend_switches_to_the_account_with_the_most_room_which_need_not_be_the_one_spent_on() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work", "spare", "personal"]).await;
    out_until(&s, Service::Anthropic, "personal", SignedDuration::from_mins(90));
    s.world.set_used(Service::Anthropic, "work", 100.0, 60.0);
    s.world.set_used(Service::Anthropic, "spare", 10.0, 10.0);
    let session = Grant {
        clears: vec!["five_hour".into()],
        ..grant("g1", "session", 1)
    };
    s.world
        .set_resets(Service::Anthropic, "work", Some(resets(vec![session])));

    let reply = s.request(reset(Some(App::ClaudeCode), "work", Some("g1"))).await;

    let (active, ..) = followed(&reply);
    assert!(
        matches!(
            active,
            AfterReset::Switched { from: Some(from), to, active_out: true, .. }
                if from.name == "personal" && to.name == "spare"
        ),
        "{active:?}"
    );
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("spare"));
}

#[tokio::test]
async fn a_spend_moves_off_an_active_account_near_its_limit_as_an_early_switch_would() {
    let mut s = claude_code().await;
    s.world.set_used(Service::Anthropic, "personal", 93.0, 10.0);
    let reply = s.request(reset(Some(App::ClaudeCode), "work", None)).await;
    let (active, ..) = followed(&reply);
    assert!(
        matches!(active, AfterReset::Switched { to, active_out: false, .. } if to.name == "work"),
        "{active:?}"
    );
    assert_eq!(s.world.active_handle(App::ClaudeCode).as_deref(), Some("work"));
}

#[tokio::test]
async fn with_auto_swap_off_a_spend_switches_nothing_and_no_thread_continues() {
    let mut s = codex_every_account_out().await;
    s.world.hit_codex_limit("t1");
    s.hook(codex_stop("t1")).await;
    s.request(Request::SettingsSetAutoSwap {
        app: Some(api::App::Codex),
        value: AutoSwapSetting::Off,
    })
    .await
    .unwrap();

    let reply = s.request(reset(Some(App::Codex), "work", None)).await;

    let (active, waits_ended, threads_continuing) = followed(&reply);
    assert!(
        matches!(active, AfterReset::AutoSwapOff { on: Some(on) } if on.name == "personal"),
        "{active:?}"
    );
    assert_eq!((waits_ended, threads_continuing), (0, 0));
    assert_eq!(s.world.active_handle(App::Codex).as_deref(), Some("personal"));
    s.advance(secs(60)).await;
    assert_eq!(continued_threads(&s), NONE);
}

#[tokio::test]
async fn a_reset_spent_on_the_active_account_moves_nothing() {
    let mut s = claude_code().await;
    s.use_account(App::ClaudeCode, "work").await.unwrap();
    out_until(&s, Service::Anthropic, "work", SignedDuration::from_mins(90));
    let reply = s.request(reset(Some(App::ClaudeCode), "work", None)).await;
    assert_eq!(followed(&reply).0, &AfterReset::AlreadyOn);
}

#[tokio::test]
async fn a_spend_ends_the_wait_of_every_session_waiting_for_an_account_and_each_wakes_on_it() {
    let mut s = claude_code().await;
    out_until(&s, Service::Anthropic, "personal", SignedDuration::from_mins(180));
    out_until(&s, Service::Anthropic, "work", SignedDuration::from_mins(120));
    let mut first = s.start_hook(stop_failure("s1")).await;
    let mut second = s.start_hook(stop_failure("s2")).await;
    assert_eq!(first.verdict(), None, "every account is out, so the session waits");

    let reply = s.request(reset(Some(App::ClaudeCode), "work", None)).await;

    let (active, waits_ended, _) = followed(&reply);
    assert!(matches!(active, AfterReset::Switched { .. }), "{active:?}");
    assert_eq!(waits_ended, 2);
    // The switch just landed, so the wakes wait out the settle time, far short of the reset time.
    s.advance(secs(66)).await;
    let woken = Some(Verdict::Wake(messages::wake(&name("work"))));
    assert_eq!(first.verdict(), woken);
    assert_eq!(second.verdict(), woken);
}

#[tokio::test]
async fn a_spend_checks_whether_the_app_runs_before_renewing_another_login_to_switch_to() {
    let app = App::Codex;
    let mut s = Scenario::with_accounts(app, &["work", "spare", "personal"]).await;
    s.advance(SignedDuration::from_hours(9)).await;
    s.world.renew_active(app);
    s.world.set_used(Service::OpenAi, "personal", 100.0, 20.0);
    s.world
        .set_resets(Service::OpenAi, "spare", Some(resets(vec![credit("c1")])));
    s.world.open_app(app);
    s.world.fail_running_checks(app);
    let work = s.world.saved_login(app, "work").unwrap();

    let reply = s.request(reset(Some(app), "spare", Some("c1"))).await;

    let (active, ..) = followed(&reply);
    assert!(matches!(active, AfterReset::SwitchFailed { .. }), "{active:?}");
    assert!(s.logged_text("couldn't tell whether the app runs"));
    assert_eq!(s.switches(app), 0);
    assert!(s.world.saved_login(app, "work").unwrap().same_as(&work));
}

/// Codex with `work` and `personal` saved and `personal` active, both out, and `work` holding a credit.
async fn codex_every_account_out() -> Scenario {
    let s = Scenario::two(App::Codex).await;
    s.world.set_used(Service::OpenAi, "personal", 100.0, 20.0);
    s.world.set_used(Service::OpenAi, "work", 100.0, 20.0);
    s.world.set_resets(
        Service::OpenAi,
        "work",
        Some(Resets {
            grants: vec![credit("c1")],
            usable_count: Some(1),
        }),
    );
    s
}

#[tokio::test]
async fn a_spend_continues_codex_threads_that_stopped_with_no_account_to_continue_on() {
    let mut s = codex_every_account_out().await;
    s.world.hit_codex_limit("t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(60)).await;
    assert!(continued_threads(&s).is_empty(), "every account is out");

    let reply = s.request(reset(Some(App::Codex), "work", None)).await;

    let (active, _, threads_continuing) = followed(&reply);
    assert!(matches!(active, AfterReset::Switched { .. }), "{active:?}");
    assert_eq!(threads_continuing, 1);
    // The switch restarted Codex's daemon, which gets its ten seconds first.
    s.advance(secs(11)).await;
    assert_eq!(continued_threads(&s), ["t1"]);
}

#[tokio::test]
async fn a_spend_neither_continues_a_thread_a_client_holds_nor_counts_it() {
    let mut s = codex_every_account_out().await;
    // The rollout watch finds the held thread's limit: its host waits for its verdicts, and a hook's report
    // that doesn't wait would be refused.
    let held = s.hold(App::Codex, ROLLOUT_THREAD).await;
    s.world.hit_codex_limit(ROLLOUT_THREAD);
    s.watchers_report().await;
    s.world.hit_codex_limit("t2");
    s.hook(codex_stop("t2")).await;
    s.advance(secs(60)).await;

    let reply = s.request(reset(Some(App::Codex), "work", None)).await;

    let (_, _, threads_continuing) = followed(&reply);
    assert_eq!(threads_continuing, 1);
    s.advance(secs(11)).await;
    assert_eq!(continued_threads(&s), ["t2"]);
    drop(held);
}

#[tokio::test]
async fn a_thread_continued_before_on_the_active_account_continues_again_after_a_spend_on_it() {
    let mut s = codex_every_account_out().await;
    s.world.set_used(Service::OpenAi, "work", 10.0, 20.0);
    s.use_account(App::Codex, "work").await.unwrap();
    s.advance(SignedDuration::from_mins(30)).await;
    s.world.hit_codex_limit("t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(1)).await;
    assert_eq!(continued_threads(&s), ["t1"]);

    s.advance(secs(60)).await;
    s.world.set_used(Service::OpenAi, "work", 100.0, 20.0);
    s.world.hit_codex_limit("t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(60)).await;
    assert_eq!(
        continued_threads(&s),
        ["t1"],
        "the thread was continued once for that switch"
    );

    let reply = s.request(reset(Some(App::Codex), "work", None)).await;

    assert_eq!(followed(&reply), (&AfterReset::AlreadyOn, 0, 1));
    s.advance(secs(1)).await;
    assert_eq!(continued_threads(&s), ["t1", "t1"]);
}
