//! Headless Claude Code sessions: a failed turn is answered at once, and its wakes are left for the next
//! turn ends of the headless session and of the session that started it.

use hotswap_core::model::{App, Service};
use hotswap_core::output::messages;
use hotswap_core::session::hook::{HeadlessStop, SESSION_ID_VAR};
use hotswap_core::usage::{Usage, Window};
use hotswap_engine::ports::ProcessInfo;
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::AutoSwapSetting;
use hotswap_sandbox::{Scenario, Verdict, headless, name, stop, stop_failure};
use jiff::SignedDuration;
use jiff::tz::TimeZone;

use crate::{secs, wake};

const CODE: App = App::ClaudeCode;
const ANTHROPIC: Service = Service::Anthropic;

/// `work` and `personal` saved for Claude Code, `personal` active and out, so a limit switches to `work`.
async fn personal_out() -> Scenario {
    let s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    s
}

/// A headless Claude Code process, started by session `starter`.
fn headless_process(s: &Scenario, pid: u32, starter: &str) {
    s.world.add_process(
        pid,
        ProcessInfo {
            command: "claude".into(),
            tty: None,
            parent: None,
        },
        [(SESSION_ID_VAR.to_owned(), starter.to_owned())],
    );
}

fn stopped(session: &str, at: jiff::Timestamp) -> HeadlessStop {
    HeadlessStop {
        session_id: session.into(),
        cwd: Some(format!("/src/{session}")),
        at,
    }
}

#[tokio::test]
async fn a_headless_failed_turn_is_answered_at_once_and_leaves_wakes_for_it_and_its_starter() {
    let mut s = personal_out().await;
    headless_process(&s, 900, "parent");

    let mut hook = s.start_hook(headless(stop_failure("child"), 900)).await;

    assert_eq!(hook.verdict(), Some(Verdict::Done));
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    let left = &s.engine().state().left_wakes;
    assert_eq!(left.keys().collect::<Vec<_>>(), ["child", "parent"]);
    assert_eq!(left["parent"].headless, [stopped("child", s.world.now())]);
    assert!(
        s.logged_line("claude-code: left wakes for headless session child and for session parent, which started it")
    );
}

#[tokio::test]
async fn the_starter_is_woken_at_its_next_turn_end_with_the_headless_session_named() {
    let mut s = personal_out().await;
    headless_process(&s, 900, "parent");
    let stopped_at = s.world.now();
    s.hook(headless(stop_failure("child"), 900)).await;
    s.advance(SignedDuration::from_mins(2)).await;

    let verdict = s.hook(stop("parent")).await;

    let expected = messages::headless(
        &[stopped("child", stopped_at)],
        &name("work"),
        s.world.now(),
        &TimeZone::UTC,
    );
    assert_eq!(verdict, Verdict::Wake(expected.unwrap()));
    assert_eq!(s.hook(stop("child")).await, wake("work"));
    s.advance(secs(31)).await;
    assert_eq!(s.hook(stop("parent")).await, Verdict::Done);
}

#[tokio::test]
async fn each_headless_session_a_session_started_is_listed_once() {
    let mut s = personal_out().await;
    headless_process(&s, 901, "parent");
    headless_process(&s, 902, "parent");
    s.hook(headless(stop_failure("first"), 901)).await;
    s.hook(headless(stop_failure("second"), 902)).await;
    s.hook(headless(stop_failure("first"), 901)).await;
    s.advance(SignedDuration::from_mins(2)).await;

    let Verdict::Wake(message) = s.hook(stop("parent")).await else {
        panic!("expected a wake");
    };

    assert_eq!(message.matches("- first (in /src/first").count(), 1, "{message}");
    assert_eq!(message.matches("- second (in /src/second").count(), 1, "{message}");
    assert!(message.contains("`claude -p --resume <session id>`"));
}

#[tokio::test]
async fn a_headless_session_no_session_started_gets_only_its_own_wake() {
    let mut s = personal_out().await;
    // Its starting environment holds its own session ID.
    headless_process(&s, 900, "child");

    s.hook(headless(stop_failure("child"), 900)).await;

    let left = &s.engine().state().left_wakes;
    assert_eq!(left.keys().collect::<Vec<_>>(), ["child"]);
    assert_eq!(left["child"].headless, []);
    assert!(s.logged_line("claude-code: left a wake for headless session child, which no session started"));
}

#[tokio::test]
async fn turning_auto_swap_off_drops_the_left_wakes() {
    let mut s = personal_out().await;
    headless_process(&s, 900, "parent");
    s.hook(headless(stop_failure("child"), 900)).await;

    s.request(Request::SettingsSetAutoSwap {
        app: None,
        value: AutoSwapSetting::Off,
    })
    .await
    .unwrap();

    assert!(s.engine().state().left_wakes.is_empty());
    assert_eq!(s.hook(stop("parent")).await, Verdict::Done);
}

#[tokio::test]
async fn a_left_wake_is_dropped_when_the_active_account_has_no_room() {
    let mut s = personal_out().await;
    headless_process(&s, 900, "parent");
    s.hook(headless(stop_failure("child"), 900)).await;
    s.advance(SignedDuration::from_mins(2)).await;
    s.world.set_used(ANTHROPIC, "work", 100.0, 20.0);

    assert_eq!(s.hook(stop("parent")).await, Verdict::Done);

    assert!(s.logged_line("claude-code: dropped the wake left for session parent: the active account has no room"));
    assert!(!s.engine().state().left_wakes.contains_key("parent"));
}

#[tokio::test]
async fn left_wakes_expire_after_an_hour() {
    let mut s = personal_out().await;
    headless_process(&s, 900, "parent");
    s.hook(headless(stop_failure("child"), 900)).await;
    s.advance(SignedDuration::from_mins(60)).await;

    assert_eq!(s.hook(stop("parent")).await, Verdict::Done);
    assert_eq!(s.hook(stop("child")).await, Verdict::Done);
}

#[tokio::test]
async fn left_wakes_survive_a_restart() {
    let mut s = personal_out().await;
    headless_process(&s, 900, "parent");
    s.hook(headless(stop_failure("child"), 900)).await;
    let mut s = s.restart();
    s.advance(SignedDuration::from_mins(2)).await;

    assert!(matches!(s.hook(stop("parent")).await, Verdict::Wake(message) if message.contains("child")));
}

#[tokio::test]
async fn a_headless_turn_that_ends_on_a_usage_limit_note_is_woken_like_an_interactive_one() {
    let mut s = personal_out().await;
    s.world.append_transcript(
        "child",
        r#"{"type":"user","isMeta":true,"uuid":"n1","message":{"role":"user","content":"[Usage limit reached.]"}}"#,
    );
    let ended_at = s.world.now();

    let verdict = s.hook(headless(stop("child"), 900)).await;

    assert_eq!(verdict, wake("work"));
    assert_eq!(s.world.now(), ended_at + secs(35));
}

#[tokio::test]
async fn a_headless_wait_outlives_its_hook_and_leaves_wakes_once_an_account_is_back() {
    let mut s = personal_out().await;
    let back = |minutes| Usage {
        five_hour: Some(Window {
            used_percent: 100.0,
            resets_at: Some(s.world.now() + SignedDuration::from_mins(minutes)),
        }),
        weekly: None,
    };
    let (personal, work) = (back(180), back(60));
    s.world.set_usage(ANTHROPIC, "personal", Ok(personal));
    s.world.set_usage(ANTHROPIC, "work", Ok(work));
    headless_process(&s, 900, "parent");
    let hook = s.start_hook(headless(stop_failure("child"), 900)).await;
    drop(hook);
    assert!(s.engine().state().left_wakes.is_empty());

    s.advance(SignedDuration::from_mins(62)).await;

    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    let left = &s.engine().state().left_wakes;
    assert_eq!(left.keys().collect::<Vec<_>>(), ["child", "parent"]);
}
