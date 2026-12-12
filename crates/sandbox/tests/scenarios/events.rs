//! Following events: the snapshot a subscription starts from, the events that say what happened, the
//! entries that changed, by a step or by time alone, and how a subscription ends.

use std::path::PathBuf;

use hotswap_core::model::{App, Service};
use hotswap_protocol::accounts::{
    self as api, AccountId, ActiveAccount, AppEntry, SetupProblemCode, SignedOutReason, Status,
};
use hotswap_protocol::event::{Event, EventEnvelope, LimitDecision, SwitchTrigger};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::AutoSwapSetting;
use hotswap_protocol::sign_in::SignInStep;
use hotswap_sandbox::{Scenario, Verdict, codex_stop, entry, environment, key, stop, stop_failure};
use jiff::{SignedDuration, Timestamp};

use crate::{idle, mins, out_until, secs};

const CODE: App = App::ClaudeCode;
const CODEX: App = App::Codex;
const ANTHROPIC: Service = Service::Anthropic;
const OPENAI: Service = Service::OpenAi;

/// How long running Claude Code sessions take to pick up a switch.
const SETTLE: SignedDuration = SignedDuration::from_secs(65);

/// How an event names an account of the service.
fn id(service: Service, handle: &str) -> AccountId {
    AccountId {
        key: key(service, handle).to_string(),
        name: handle.to_owned(),
    }
}

/// Each event's kind, in order.
fn kinds(events: &[EventEnvelope]) -> Vec<String> {
    events
        .iter()
        .map(|envelope| match serde_json::to_value(&envelope.event) {
            Ok(value) => value["type"].as_str().unwrap_or_default().to_owned(),
            Err(error) => panic!("an event didn't serialize: {error}"),
        })
        .collect()
}

/// The entry of the last `app_changed` among the events.
fn changed_entry(events: &[EventEnvelope]) -> &AppEntry {
    events
        .iter()
        .rev()
        .find_map(|envelope| match &envelope.event {
            Event::AppChanged { entry } => Some(entry),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no entry changed among {events:?}"))
}

fn set_auto_swap(on: bool) -> Request {
    Request::SettingsSetAutoSwap {
        app: None,
        value: if on { AutoSwapSetting::On } else { AutoSwapSetting::Off },
    }
}

#[tokio::test]
async fn a_subscription_starts_from_the_run_id_the_settings_and_a_snapshot_of_every_app() {
    let mut s = Scenario::two(CODE).await;

    let mut sub = s.subscribe(None, None).await;

    assert_eq!(sub.run_id, s.engine().run_id());
    assert!(sub.settings.auto_swap.default);
    assert_eq!(sub.accounts.apps.len(), App::ALL.len());
    assert!(entry(&sub.accounts, CODE, "personal").in_use);
    assert!(!entry(&sub.accounts, CODE, "work").in_use);
    s.advance(mins(5)).await;
    assert_eq!(sub.events(), []);
}

#[tokio::test]
async fn a_switch_is_announced_with_its_trigger_then_the_entry_that_changed() {
    let mut s = Scenario::two(CODE).await;
    let mut sub = s.subscribe(None, None).await;

    s.use_account(CODE, "work").await.unwrap();

    let events = sub.events();
    // The second entry is the outgoing login's new expiry, once the switch renewed it.
    assert_eq!(kinds(&events), ["switched", "app_changed", "app_changed"]);
    assert_eq!(events.iter().map(|event| event.seq).collect::<Vec<_>>(), [1, 2, 3]);
    assert!(events.iter().all(|event| Timestamp::from(event.at) == s.world.now()));
    assert_eq!(
        events[0].event,
        Event::Switched {
            app: CODE.into(),
            from: Some(id(ANTHROPIC, "personal")),
            to: id(ANTHROPIC, "work"),
            trigger: SwitchTrigger::Command,
        }
    );
    let changed = changed_entry(&events);
    assert_eq!(changed.app, api::App::from(CODE));
    assert_eq!(changed.active, ActiveAccount::Saved(id(ANTHROPIC, "work")));
    assert_eq!(
        changed.settling_until.map(Timestamp::from),
        Some(s.world.now() + SETTLE)
    );
}

#[tokio::test]
async fn an_entry_that_changes_by_time_alone_goes_out_from_a_timer_at_that_moment() {
    let mut s = Scenario::two(CODE).await;
    let mut sub = s.subscribe(None, None).await;
    s.use_account(CODE, "work").await.unwrap();
    let switched_at = s.world.now();
    sub.events();

    assert_eq!(s.engine().next_timer(), Some(switched_at + SETTLE));
    s.advance(SETTLE).await;

    let events = sub.events();
    assert_eq!(kinds(&events), ["app_changed"]);
    assert_eq!(events[0].seq, 4);
    assert_eq!(Timestamp::from(events[0].at), switched_at + SETTLE);
    assert_eq!(changed_entry(&events).settling_until, None);
    // Only the reading taken as personal's login was noticed, two seconds in, changes later: ten minutes
    // on, it stops counting as recent.
    let read_at: Timestamp = "2026-11-07T12:00:02Z".parse().unwrap();
    assert_eq!(
        s.engine().next_timer(),
        Some(read_at + mins(10)),
        "nothing else changes by time"
    );
}

#[tokio::test]
async fn without_a_subscriber_no_timer_waits_for_entries_to_change() {
    let mut s = Scenario::two(CODE).await;
    s.use_account(CODE, "work").await.unwrap();
    s.list(None).await;
    assert!(idle(&s));

    let sub = s.subscribe(None, None).await;
    assert!(!idle(&s));

    drop(sub);
    s.request(Request::SettingsGet).await.unwrap();
    assert!(idle(&s));
}

#[tokio::test]
async fn a_window_that_resets_brings_its_account_back_at_the_reset_time() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "work", mins(5));
    let mut sub = s.subscribe(None, None).await;
    s.list(Some(CODE)).await;
    let read_at = s.world.now();
    assert_eq!(kinds(&sub.events()), ["app_changed"]);

    // The reading stops counting as recent after 20 seconds, which changes its entry too.
    assert_eq!(s.engine().next_timer(), Some(read_at + secs(20)));
    s.advance(secs(20)).await;
    assert_eq!(kinds(&sub.events()), ["app_changed"]);
    s.advance(mins(5) - secs(20)).await;

    let events = sub.events();
    assert_eq!(kinds(&events), ["account_back", "app_changed"]);
    assert_eq!(
        events[0].event,
        Event::AccountBack {
            app: CODE.into(),
            account: id(ANTHROPIC, "work"),
        }
    );
    assert_eq!(Timestamp::from(events[0].at), read_at + mins(5));
    let work = changed_entry(&events)
        .accounts
        .iter()
        .find(|account| account.name == "work")
        .map(|account| &account.usage);
    let Some(hotswap_protocol::accounts::Usage::Known(usage)) = work else {
        panic!("expected work's reading, got {work:?}");
    };
    assert_eq!(usage.status, Status::Ready);
    assert_eq!(usage.windows[0].used_percent, 0.0);
}

#[tokio::test]
async fn a_new_reading_with_room_brings_an_out_account_back() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "work", 100.0, 20.0);
    s.list(Some(CODE)).await;
    let mut sub = s.subscribe(None, None).await;

    s.world.set_used(ANTHROPIC, "work", 10.0, 20.0);
    s.advance(secs(20)).await;
    sub.events();
    s.list(Some(CODE)).await;

    assert_eq!(kinds(&sub.events()), ["account_back", "app_changed"]);
}

#[tokio::test]
async fn a_limit_is_announced_with_the_decision_then_the_switch_and_once_settled_the_wake() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    let mut sub = s.subscribe(None, None).await;

    let verdict = s.hook(stop_failure("s1")).await;

    assert!(matches!(verdict, Verdict::Wake(_)), "{verdict:?}");
    let events = sub.events();
    // The outgoing login's renewal moves its expiry, the readings stop counting as recent 20 seconds in, and
    // the wake goes out once the settle time ends.
    assert_eq!(
        kinds(&events),
        [
            "limit_hit",
            "switched",
            "app_changed",
            "app_changed",
            "app_changed",
            "session_resumed",
            "app_changed"
        ]
    );
    let Event::LimitHit {
        app,
        session_id,
        account,
        decision,
        reason,
    } = &events[0].event
    else {
        panic!("expected the limit, got {:?}", events[0]);
    };
    assert_eq!(*app, api::App::from(CODE));
    assert_eq!(session_id, "s1");
    assert_eq!(account.as_ref(), Some(&id(ANTHROPIC, "personal")));
    assert_eq!(*decision, LimitDecision::Switch);
    assert!(reason.contains("out"), "{reason}");
    assert!(matches!(
        &events[1].event,
        Event::Switched { trigger: SwitchTrigger::UsageLimit, to, .. } if *to == id(ANTHROPIC, "work")
    ));
    assert_eq!(
        events[5].event,
        Event::SessionResumed {
            app: CODE.into(),
            session_id: String::from("s1"),
            account: id(ANTHROPIC, "work"),
        }
    );
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6, 7]
    );
}

#[tokio::test]
async fn a_wait_is_announced_and_the_switch_when_an_account_is_back_says_why() {
    let mut s = Scenario::two(CODE).await;
    let failed_at = s.world.now();
    out_until(&s, ANTHROPIC, "personal", mins(90));
    out_until(&s, ANTHROPIC, "work", mins(60));
    let mut sub = s.subscribe(None, None).await;

    let verdict = s.hook(stop_failure("s1")).await;

    assert!(matches!(verdict, Verdict::Wake(_)), "{verdict:?}");
    let events = sub.events();
    assert_eq!(kinds(&events)[..3], ["limit_hit", "session_waiting", "app_changed"]);
    assert!(matches!(
        &events[0].event,
        Event::LimitHit {
            decision: LimitDecision::Wait,
            ..
        }
    ));
    assert_eq!(
        events[1].event,
        Event::SessionWaiting {
            app: CODE.into(),
            session_id: String::from("s1"),
            until: (failed_at + mins(61)).into(),
            back_at: (failed_at + mins(60)).into(),
        }
    );
    let back = events
        .iter()
        .position(|event| matches!(event.event, Event::AccountBack { .. }))
        .unwrap_or_else(|| panic!("work never came back: {events:?}"));
    assert_eq!(Timestamp::from(events[back].at), failed_at + mins(60));
    let switched = events
        .iter()
        .position(|event| {
            matches!(
                event.event,
                Event::Switched {
                    trigger: SwitchTrigger::AccountBack,
                    ..
                }
            )
        })
        .unwrap_or_else(|| panic!("no switch when work came back: {events:?}"));
    assert!(back < switched);
    assert!(matches!(
        events.last().map(|event| &event.event),
        Some(Event::SessionResumed { .. } | Event::AppChanged { .. })
    ));
}

#[tokio::test]
async fn an_early_switch_is_announced_as_one() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 20.0, 92.0);
    let mut sub = s.subscribe(None, None).await;

    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);

    let events = sub.events();
    // The second entry is the outgoing login's new expiry, once the switch renewed it.
    assert_eq!(kinds(&events), ["switched", "app_changed", "app_changed"]);
    assert!(matches!(
        events[0].event,
        Event::Switched {
            trigger: SwitchTrigger::EarlySwitch,
            ..
        }
    ));
}

#[tokio::test]
async fn a_codex_limit_switches_and_the_thread_continued_later_is_announced() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.hit_codex_limit("t1");
    let mut sub = s.subscribe(None, None).await;

    assert_eq!(s.hook(codex_stop("t1")).await, Verdict::Done);
    s.advance(secs(10)).await;

    let events = sub.events();
    assert_eq!(kinds(&events), ["switched", "app_changed", "session_resumed"]);
    assert!(matches!(
        events[0].event,
        Event::Switched {
            trigger: SwitchTrigger::UsageLimit,
            ..
        }
    ));
    assert_eq!(
        events[2].event,
        Event::SessionResumed {
            app: CODEX.into(),
            session_id: String::from("t1"),
            account: id(OPENAI, "work"),
        }
    );
}

#[tokio::test]
async fn an_account_saved_from_the_apps_own_sign_in_is_announced() {
    let mut s = Scenario::two(CODE).await;
    let mut sub = s.subscribe(None, None).await;

    s.world.add_account(ANTHROPIC, "spare");
    s.sign_in(CODE, "spare").await;

    let events = sub.events();
    assert_eq!(kinds(&events), ["account_saved", "app_changed"]);
    assert_eq!(
        events[0].event,
        Event::AccountSaved {
            app: CODE.into(),
            account: id(ANTHROPIC, "spare"),
        }
    );
    assert_eq!(
        changed_entry(&events).active,
        ActiveAccount::Saved(id(ANTHROPIC, "spare"))
    );
}

#[tokio::test]
async fn a_login_the_service_rejects_is_announced_as_signed_out() {
    let mut s = Scenario::two(CODE).await;
    let mut sub = s.subscribe(None, None).await;

    s.world.revoke(ANTHROPIC, "work");
    s.list(Some(CODE)).await;

    let events = sub.events();
    assert_eq!(kinds(&events), ["signed_out", "app_changed"]);
    let Event::SignedOut {
        app,
        account,
        reason,
        message,
    } = &events[0].event
    else {
        panic!("expected the mark, got {:?}", events[0]);
    };
    assert_eq!((*app, account), (api::App::from(CODE), &id(ANTHROPIC, "work")));
    assert_eq!(*reason, SignedOutReason::Rejected);
    assert_eq!(message, "signed out");
}

#[tokio::test]
async fn a_codex_sign_in_is_a_switch_by_sign_in_that_saves_an_account() {
    let mut s = Scenario::with_accounts(CODEX, &["work"]).await;
    s.world.add_account(OPENAI, "personal");
    let mut sub = s.subscribe(None, None).await;

    let Ok(Outcome::SignInStarted {
        sign_in,
        step: SignInStep::Run(command),
        ..
    }) = s.start_sign_in(CODEX).await
    else {
        panic!("expected a sign-in to run");
    };
    s.world
        .codex_signs_in_at(&PathBuf::from(&command.add_env["CODEX_HOME"]), "personal");
    s.finish_sign_in(&sign_in).await.unwrap();

    let events = sub.events();
    assert_eq!(kinds(&events), ["switched", "account_saved", "app_changed"]);
    assert_eq!(
        events[0].event,
        Event::Switched {
            app: CODEX.into(),
            from: Some(id(OPENAI, "work")),
            to: id(OPENAI, "personal"),
            trigger: SwitchTrigger::SignIn,
        }
    );
}

#[tokio::test]
async fn a_claude_code_sign_in_to_another_account_is_a_switch_by_sign_in() {
    let mut s = Scenario::with_accounts(CODE, &["work"]).await;
    let mut sub = s.subscribe(None, None).await;
    let Ok(Outcome::SignInStarted { sign_in, .. }) = s.start_sign_in(CODE).await else {
        panic!("expected a sign-in");
    };

    s.world.add_account(ANTHROPIC, "personal");
    s.world.sign_in(CODE, "personal");
    s.finish_sign_in(&sign_in).await.unwrap();

    let events = sub.events();
    assert_eq!(kinds(&events), ["switched", "account_saved", "app_changed"]);
    assert_eq!(
        events[0].event,
        Event::Switched {
            app: CODE.into(),
            from: Some(id(ANTHROPIC, "work")),
            to: id(ANTHROPIC, "personal"),
            trigger: SwitchTrigger::SignIn,
        }
    );
}

#[tokio::test]
async fn changed_settings_go_to_every_subscriber_before_the_entries() {
    let mut s = Scenario::two(CODE).await;
    let mut sub = s.subscribe(None, None).await;

    s.request(set_auto_swap(false)).await.unwrap();

    let events = sub.events();
    assert_eq!(kinds(&events), ["settings_changed", "app_changed", "app_changed"]);
    let Event::SettingsChanged { settings } = &events[0].event else {
        panic!("expected the settings, got {:?}", events[0]);
    };
    assert!(!settings.auto_swap.default);
    let apps: Vec<_> = events[1..]
        .iter()
        .map(|event| match &event.event {
            Event::AppChanged { entry } => entry.app,
            other => panic!("expected an entry, got {other:?}"),
        })
        .collect();
    assert_eq!(apps, [api::App::from(CODE), api::App::from(CODEX)]);
}

#[tokio::test]
async fn a_subscription_to_some_apps_hears_only_about_them() {
    let mut s = Scenario::two(CODE).await;
    let mut codex = s.subscribe(Some(&[CODEX]), None).await;
    let mut code = s.subscribe(Some(&[CODE]), None).await;
    assert_eq!(codex.accounts.apps.len(), 1);
    assert_eq!(codex.accounts.apps[0].app, api::App::from(CODEX));

    s.use_account(CODE, "work").await.unwrap();

    assert_eq!(codex.events(), []);
    assert_eq!(kinds(&code.events()), ["switched", "app_changed", "app_changed"]);
}

#[tokio::test]
async fn each_subscriber_gets_entries_judged_by_its_own_environment() {
    let mut s = Scenario::two(CODE).await;
    let mut bypassed = s.subscribe(Some(&[CODE]), environment(&["ANTHROPIC_API_KEY"])).await;
    let mut plain = s.subscribe(Some(&[CODE]), None).await;
    let problem = |entry: &AppEntry| entry.setup_problem.as_ref().map(|problem| problem.code);
    assert_eq!(problem(&bypassed.accounts.apps[0]), Some(SetupProblemCode::Environment));
    assert_eq!(problem(&plain.accounts.apps[0]), None);

    s.use_account(CODE, "work").await.unwrap();

    assert_eq!(
        problem(changed_entry(&bypassed.events())),
        Some(SetupProblemCode::Environment)
    );
    assert_eq!(problem(changed_entry(&plain.events())), None);
}

#[tokio::test]
async fn a_subscriber_that_never_reads_is_dropped_at_the_bound_while_auto_swap_keeps_working() {
    let mut s = Scenario::two(CODE).await;
    let stuck = s.subscribe(None, None).await;
    let mut reader = s.subscribe(None, None).await;

    // Each change of the default sends its settings and two apps' entries: 90 of them overflow 256.
    for on in (0..90).map(|turn| turn % 2 == 1) {
        s.request(set_auto_swap(on)).await.unwrap();
        reader.events();
    }

    assert!(stuck.ended());
    assert_eq!(stuck.unread(), 256);
    assert!(!reader.ended());
    assert!(
        s.world
            .log_lines()
            .iter()
            .any(|line| line.ends_with("a subscriber fell behind, so its subscription ended"))
    );
    s.request(set_auto_swap(true)).await.unwrap();
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    assert!(matches!(s.hook(stop_failure("s1")).await, Verdict::Wake(_)));
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    assert!(kinds(&reader.events()).contains(&String::from("switched")));
}

#[tokio::test]
async fn a_subscriber_whose_connection_closed_is_dropped_at_the_next_step() {
    let mut s = Scenario::two(CODE).await;
    let sub = s.subscribe(None, None).await;
    drop(sub);

    s.use_account(CODE, "work").await.unwrap();

    assert!(idle(&s), "no subscriber keeps a timer");
}

#[tokio::test]
async fn a_daemon_that_stops_says_so_to_each_subscriber_and_ends_its_subscription() {
    let mut s = Scenario::two(CODE).await;
    let mut sub = s.subscribe(None, None).await;
    s.use_account(CODE, "work").await.unwrap();

    s.request(Request::DaemonShutdown).await.unwrap();

    let events = sub.events();
    assert_eq!(
        kinds(&events),
        ["switched", "app_changed", "app_changed", "daemon_stopping"]
    );
    assert_eq!(events[3].seq, 4);
    assert!(sub.ended());
    assert!(idle(&s));
}
