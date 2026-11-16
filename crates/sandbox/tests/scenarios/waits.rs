//! When every account is out: the hook waits for the first one back, and a restart ends the wait.

use hotswap_core::model::{App, Service};
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::AutoSwapSetting;
use hotswap_sandbox::{Scenario, Verdict, by_name, stop_failure};
use jiff::SignedDuration;

use crate::{mins, out_until, wake};

const CODE: App = App::ClaudeCode;
const ANTHROPIC: Service = Service::Anthropic;

#[tokio::test]
async fn when_every_account_is_out_the_hook_waits_a_minute_past_the_first_reset_and_wakes() {
    let mut s = Scenario::two(CODE).await;
    let failed_at = s.world.now();
    out_until(&s, ANTHROPIC, "personal", mins(60));
    out_until(&s, ANTHROPIC, "work", mins(90));

    let verdict = s.hook(stop_failure("s1")).await;

    assert_eq!(verdict, wake("personal"));
    assert_eq!(s.world.now(), failed_at + mins(61));
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("personal"));
    assert!(s.logged_line("claude-code: limit hit on personal, waiting until 1:01 PM: every account is out"));
}

#[tokio::test]
async fn of_several_waiting_sessions_only_the_first_switches_and_the_rest_wake() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "personal", mins(180));
    out_until(&s, ANTHROPIC, "work", mins(60));
    let before = s.switches(CODE);
    let mut first = s.start_hook(stop_failure("s1")).await;
    let mut second = s.start_hook(stop_failure("s2")).await;

    s.advance(mins(62)).await;

    assert_eq!(first.verdict(), Some(wake("work")));
    assert_eq!(second.verdict(), Some(wake("work")));
    assert_eq!(s.switches(CODE) - before, 1);
    assert!(s.logged_line("claude-code: an account is back: personal -> work"));
}

#[tokio::test]
async fn turning_auto_swap_off_ends_a_wait_without_a_wake() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "personal", mins(60));
    out_until(&s, ANTHROPIC, "work", mins(60));
    let mut hook = s.start_hook(stop_failure("s1")).await;
    assert_eq!(hook.verdict(), None);

    s.request(Request::SettingsSetAutoSwap {
        app: None,
        value: AutoSwapSetting::Off,
    })
    .await
    .unwrap();

    assert_eq!(hook.verdict(), Some(Verdict::Done));
    assert_eq!(s.engine().next_timer(), None);
    assert!(s.logged_line("claude-code: auto-swap is off, so 1 waits end and 0 left wakes are dropped"));
}

#[tokio::test]
async fn an_active_login_whose_token_expired_during_the_wait_wakes_once_its_own_reset_passed() {
    let mut s = Scenario::two(CODE).await;
    // The active login's access token lasts 8 hours from its sign-in, and the wait outlasts it.
    s.advance(SignedDuration::from_hours(5)).await;
    out_until(&s, ANTHROPIC, "personal", mins(200));
    out_until(&s, ANTHROPIC, "work", mins(300));
    let mut hook = s.start_hook(stop_failure("s1")).await;
    let calls = s.world.usage_calls(ANTHROPIC, "personal");

    s.advance(mins(202)).await;

    assert_eq!(hook.verdict(), Some(wake("personal")));
    assert_eq!(
        s.world.usage_calls(ANTHROPIC, "personal"),
        calls,
        "an expired token is never used"
    );
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("personal"));
    assert!(s.logged_line("claude-code: the active account is back, so session s1 wakes"));
}

#[tokio::test]
async fn a_reserve_account_is_used_before_waiting() {
    let mut s = Scenario::two(CODE).await;
    s.request(Request::AccountsSetReserve {
        app: CODE.into(),
        account: by_name("work"),
        on: true,
        environment: None,
    })
    .await
    .unwrap();
    s.world.set_used(ANTHROPIC, "work", 70.0, 0.0);
    out_until(&s, ANTHROPIC, "personal", mins(60));

    assert_eq!(s.hook(stop_failure("s1")).await, wake("work"));
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
}

#[tokio::test]
async fn a_reset_after_the_hook_would_time_out_is_left_to_claude_code() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 0.0, 100.0);
    s.world.set_used(ANTHROPIC, "work", 0.0, 100.0);

    assert_eq!(s.hook(stop_failure("s1")).await, Verdict::Done);
    assert_eq!(s.engine().next_timer(), None);
    assert!(s.logged_line(
        "claude-code: limit hit on personal, staying: every account is out, and none is back before the hook times \
         out"
    ));
}

#[tokio::test]
async fn a_waiting_hook_whose_session_ends_neither_switches_nor_wakes() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "personal", mins(180));
    out_until(&s, ANTHROPIC, "work", mins(60));
    let before = s.switches(CODE);
    drop(s.start_hook(stop_failure("s1")).await);

    s.advance(mins(62)).await;

    assert_eq!(s.switches(CODE), before);
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("personal"));
}

#[tokio::test]
async fn a_restart_ends_a_wait_and_its_hook_exits_0() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "personal", mins(60));
    out_until(&s, ANTHROPIC, "work", mins(60));
    let mut hook = s.start_hook(stop_failure("s1")).await;

    let mut s = s.restart();

    assert_eq!(hook.verdict(), Some(Verdict::Closed));
    assert_eq!(s.engine().next_timer(), None);
    s.advance(mins(62)).await;
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("personal"));
}
