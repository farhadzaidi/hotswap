//! Claude Code usage limits: the limit decision at a failed turn or a usage-limit note, and the wake that
//! follows it.

use hotswap_core::model::{App, Service};
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::AutoSwapSetting;
use hotswap_sandbox::{PendingHook, Scenario, Verdict, stop, stop_failure};

use crate::{limit_note, secs, wake};

const CODE: App = App::ClaudeCode;
const ANTHROPIC: Service = Service::Anthropic;

fn clearing_note() -> &'static str {
    r#"{"type":"user","isMeta":true,"uuid":"c1","message":{"role":"user","content":"[Earlier usage-limit notes no longer apply.]"}}"#
}

/// A note as Claude Code tags it, with text the server chose.
fn tagged_note(uuid: &str, tag: &str) -> String {
    format!(
        r#"{{"type":"user","message":{{"role":"user","content":"[Wrap up now, said the server.]"}},"isMeta":true,"turnCompanion":true,"usageLimitNote":"{tag}","uuid":"{uuid}"}}"#
    )
}

fn reply_quoting_the_note() -> &'static str {
    r#"{"type":"assistant","uuid":"r1","message":{"role":"assistant","content":"[Usage limit reached, it said earlier."}}"#
}

#[tokio::test]
async fn an_out_active_account_switches_and_wakes_once_the_settle_time_has_passed() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    let failed_at = s.world.now();

    let verdict = s.hook(stop_failure("s1")).await;

    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    assert_eq!(verdict, wake("work"));
    assert_eq!(s.world.now(), failed_at + secs(35));
    assert!(s.logged_line("claude-code: limit hit, the active account is out (5h 100%, 7d 20%): personal -> work"));
}

#[tokio::test]
async fn a_failure_within_the_settle_time_stays_and_wakes_once_it_has_passed() {
    let mut s = Scenario::two(CODE).await;
    s.use_account(CODE, "work").await.unwrap();
    let switched_at = s.world.now();
    s.advance(secs(10)).await;

    let verdict = s.hook(stop_failure("s1")).await;

    assert_eq!(verdict, wake("work"));
    assert_eq!(s.world.now(), switched_at + secs(35));
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    assert!(s.logged_line("claude-code: limit hit on work, staying: the session was still on the previous login"));
}

#[tokio::test]
async fn a_first_failure_on_an_account_with_room_wakes_at_once() {
    let mut s = Scenario::two(CODE).await;
    let failed_at = s.world.now();

    assert_eq!(s.hook(stop_failure("s1")).await, wake("personal"));
    assert_eq!(s.world.now(), failed_at);
    assert!(s.logged_line(
        "claude-code: limit hit on personal, staying: the active account has room, so the session tries again"
    ));
}

#[tokio::test]
async fn a_second_failure_after_the_settle_time_switches_and_wakes() {
    let mut s = Scenario::two(CODE).await;
    s.use_account(CODE, "work").await.unwrap();
    s.advance(secs(60)).await;
    assert_eq!(s.hook(stop_failure("s1")).await, wake("work"));
    s.advance(secs(10)).await;

    let verdict = s.hook(stop_failure("s1")).await;

    assert_eq!(verdict, wake("personal"));
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("personal"));
    assert!(
        s.logged_line("claude-code: limit hit, the session failed twice on an account with room: work -> personal")
    );
}

#[tokio::test]
async fn with_auto_swap_off_a_limit_stays_without_a_wake_or_a_usage_read() {
    let mut s = Scenario::two(CODE).await;
    s.request(Request::SettingsSetAutoSwap {
        app: None,
        value: AutoSwapSetting::Off,
    })
    .await
    .unwrap();
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);

    assert_eq!(s.hook(stop_failure("s1")).await, Verdict::Done);
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("personal"));
    assert_eq!(s.world.usage_calls(ANTHROPIC, "personal"), 0);
    assert!(s.logged_line("claude-code: limit hit on personal, staying: auto-swap is off"));
}

#[tokio::test]
async fn with_one_saved_login_a_limit_stays_without_a_wake() {
    let mut s = Scenario::with_accounts(CODE, &["work"]).await;
    s.world.set_used(ANTHROPIC, "work", 100.0, 20.0);

    assert_eq!(s.hook(stop_failure("s1")).await, Verdict::Done);
    assert_eq!(s.world.usage_calls(ANTHROPIC, "work"), 0);
    assert!(s.logged_line("claude-code: limit hit on work, staying: fewer than two accounts are saved"));
}

#[tokio::test]
async fn an_active_login_nobody_can_name_is_never_switched_away_from() {
    let mut s = Scenario::two(CODE).await;
    s.world.add_account(ANTHROPIC, "stranger");
    // Claude Code signs in by itself while the service can't be reached, so hotswap can't name it.
    s.world.sign_in(CODE, "stranger");
    s.world.set_unreachable(ANTHROPIC, true);

    assert_eq!(s.hook(stop_failure("s1")).await, Verdict::Done);
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("stranger"));
    assert!(s.logged_line(
        "claude-code: limit hit on an unidentified login, staying: the active login isn't saved, so a switch would \
         lose it"
    ));
}

#[tokio::test]
async fn a_usage_limit_note_at_a_turn_end_counts_as_a_limit_once() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    s.world.append_transcript("s1", &limit_note("n1"));

    assert_eq!(s.hook(stop("s1")).await, wake("work"));
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    s.advance(secs(60)).await;

    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);
    assert_eq!(s.switches(CODE), 1);
}

#[tokio::test]
async fn a_note_only_quoted_in_a_reply_or_cleared_later_is_no_limit() {
    let mut s = Scenario::two(CODE).await;
    s.world.append_transcript("quoted", reply_quoting_the_note());
    s.world.append_transcript("cleared", &limit_note("n1"));
    s.world.append_transcript("cleared", clearing_note());

    assert_eq!(s.hook(stop("quoted")).await, Verdict::Done);
    assert_eq!(s.hook(stop("cleared")).await, Verdict::Done);
    assert!(!s.world.log_lines().iter().any(|line| line.contains("limit hit")));
}

#[tokio::test]
async fn a_tagged_note_counts_by_its_tag_whatever_text_the_server_chose() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    s.world.append_transcript("s1", &tagged_note("n1", "wrap_up"));

    assert_eq!(s.hook(stop("s1")).await, wake("work"));
}

#[tokio::test]
async fn a_release_or_a_near_limit_note_is_no_limit() {
    let mut s = Scenario::two(CODE).await;
    s.world.append_transcript("released", &tagged_note("n1", "wrap_up"));
    s.world.append_transcript("released", &tagged_note("r1", "release"));
    s.world.append_transcript("near", &tagged_note("a1", "near_limit"));

    assert_eq!(s.hook(stop("released")).await, Verdict::Done);
    assert_eq!(s.hook(stop("near")).await, Verdict::Done);
    assert!(!s.world.log_lines().iter().any(|line| line.contains("limit hit")));
}

#[tokio::test]
async fn a_near_limit_note_runs_the_early_check_at_once_with_a_fresh_read_and_only_once() {
    let mut s = Scenario::two(CODE).await;
    // An early check runs now, so the next isn't due for five minutes.
    s.hook(stop("s0")).await;
    s.world.set_used(ANTHROPIC, "personal", 96.0, 20.0);
    s.advance(secs(5)).await;
    let reads = s.world.usage_calls(ANTHROPIC, "personal");
    s.world.append_transcript("s1", &tagged_note("a1", "near_limit"));

    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);

    assert_eq!(s.world.usage_calls(ANTHROPIC, "personal"), reads + 1);
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    assert!(s.logged_line("claude-code: early switch, the active account is near its limit: personal -> work"));
    assert!(!s.world.log_lines().iter().any(|line| line.contains("limit hit")));

    s.advance(secs(5)).await;
    let reads = s.world.usage_calls(ANTHROPIC, "work");
    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);
    assert_eq!(s.world.usage_calls(ANTHROPIC, "work"), reads);
}

#[tokio::test]
async fn a_failed_turn_marks_the_sessions_latest_note_handled() {
    let mut s = Scenario::two(CODE).await;
    s.world.append_transcript("s1", &limit_note("n1"));
    assert_eq!(s.hook(stop_failure("s1")).await, wake("personal"));
    s.advance(secs(60)).await;

    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);
    let limits = s
        .world
        .log_lines()
        .iter()
        .filter(|line| line.contains("limit hit"))
        .count();
    assert_eq!(limits, 1);
}

#[tokio::test]
async fn handled_notes_are_remembered_across_a_restart() {
    let mut s = Scenario::two(CODE).await;
    s.world.append_transcript("s1", &limit_note("n1"));
    s.hook(stop("s1")).await;
    let mut s = s.restart();
    s.advance(secs(60)).await;

    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);
}

#[tokio::test]
async fn failures_in_a_burst_wake_their_session_once_per_30_seconds() {
    let mut s = Scenario::two(CODE).await;
    s.use_account(CODE, "work").await.unwrap();
    let switched_at = s.world.now();
    let mut burst = Vec::new();
    for _ in 0..3 {
        s.advance(secs(5)).await;
        burst.push(s.start_hook(stop_failure("s1")).await);
    }
    s.advance(secs(20)).await;
    assert_eq!(s.world.now(), switched_at + secs(35));
    let verdicts: Vec<Option<Verdict>> = burst.iter_mut().map(PendingHook::verdict).collect();
    assert_eq!(verdicts, [Some(wake("work")), Some(Verdict::Done), Some(Verdict::Done)]);

    // A failure 15 seconds after that wake tries again on the same account, but its wake is too soon.
    s.advance(secs(15)).await;
    assert_eq!(s.hook(stop_failure("s1")).await, Verdict::Done);
    // Another session is woken at once.
    assert_eq!(s.hook(stop_failure("s2")).await, wake("work"));
}

#[tokio::test]
async fn a_switch_during_the_wait_for_a_wake_starts_the_wait_again() {
    let mut s = Scenario::two(CODE).await;
    s.use_account(CODE, "work").await.unwrap();
    let first_switch = s.world.now();
    s.advance(secs(10)).await;
    let mut hook = s.start_hook(stop_failure("s1")).await;
    s.advance(secs(10)).await;
    s.use_account(CODE, "personal").await.unwrap();

    s.advance((first_switch + secs(54)).duration_since(s.world.now())).await;
    assert_eq!(hook.verdict(), None);
    s.advance(secs(1)).await;

    assert_eq!(hook.verdict(), Some(wake("personal")));
    assert_eq!(s.world.now(), first_switch + secs(55));
}

#[tokio::test]
async fn a_hook_whose_session_ends_loses_its_pending_wake() {
    let mut s = Scenario::two(CODE).await;
    s.request(Request::SettingsSetDebug {
        log: Some(true),
        early_switch: None,
    })
    .await
    .unwrap();
    s.use_account(CODE, "work").await.unwrap();
    let hook = s.start_hook(stop_failure("s1")).await;
    drop(hook);
    s.advance(secs(40)).await;

    assert!(s.logged_line("debug claude-code: dropped the wake for session s1: its hook ended"));
    // The dropped wake never went out, so the next failure's wake isn't held back as too soon.
    assert_eq!(s.hook(stop_failure("s1")).await, wake("work"));
}

#[tokio::test]
async fn debug_logging_shows_each_hook_event_the_limit_inputs_and_the_wake() {
    let mut s = Scenario::two(CODE).await;
    s.request(Request::SettingsSetDebug {
        log: Some(true),
        early_switch: None,
    })
    .await
    .unwrap();

    s.hook(stop_failure("s1")).await;

    for line in [
        "debug claude-code: limit for session s1 on personal: auto-swap on, 2 saved logins, last switch never, 1 \
         failures in the last hour",
        "debug claude-code: turn hit a usage limit in session s1 (0 ms)",
        "debug claude-code: woke session s1",
    ] {
        assert!(s.logged_line(line), "{line}: {:#?}", s.world.log_lines());
    }
}

#[tokio::test]
async fn a_codex_turn_end_is_answered_at_once() {
    let mut s = Scenario::two(App::Codex).await;
    let mut turn = stop("s1");
    turn.app = App::Codex.into();
    assert_eq!(s.hook(turn).await, Verdict::Done);
}
