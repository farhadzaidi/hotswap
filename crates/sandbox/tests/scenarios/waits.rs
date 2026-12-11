//! When every account is out: the hook waits for the first one back, or for the app's login to change, and a
//! restart ends the wait.

use hotswap_core::model::{App, Service};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::AutoSwapSetting;
use hotswap_sandbox::{Scenario, Verdict, by_name, stop_failure};
use jiff::SignedDuration;

use crate::{mins, out_until, secs, wake};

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
async fn a_reset_after_the_hook_would_time_out_waits_as_long_as_the_hook_may_run_then_ends_without_a_wake() {
    let mut s = Scenario::two(CODE).await;
    let failed_at = s.world.now();
    s.world.set_used(ANTHROPIC, "personal", 0.0, 100.0);
    s.world.set_used(ANTHROPIC, "work", 0.0, 100.0);
    let mut hook = s.start_hook(stop_failure("s1")).await;

    s.advance(mins(6 * 60 - 5 - 1)).await;
    assert_eq!(hook.verdict(), None);
    s.advance(mins(1)).await;

    assert_eq!(hook.verdict(), Some(Verdict::Done));
    assert_eq!(s.world.now(), failed_at + mins(6 * 60 - 5));
    assert!(s.logged_line(
        "claude-code: limit hit on personal, waiting until 5:55 PM: every account is out, and none is back before \
         the hook times out"
    ));
    assert!(s.logged_line("claude-code: session s1 stops waiting: no account is back"));
}

#[tokio::test]
async fn signing_in_to_a_new_account_with_room_wakes_the_sessions_waiting_at_the_limit_on_it() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 0.0, 100.0);
    s.world.set_used(ANTHROPIC, "work", 0.0, 100.0);
    let mut first = s.start_hook(stop_failure("s1")).await;
    let mut second = s.start_hook(stop_failure("s2")).await;
    s.advance(mins(10)).await;
    assert_eq!(first.verdict(), None);

    s.world.add_account(ANTHROPIC, "syed3");
    let sign_in = match s.start_sign_in(CODE).await {
        Ok(Outcome::SignInStarted { sign_in, .. }) => sign_in,
        other => panic!("expected a sign-in, got {other:?}"),
    };
    s.world.sign_in(CODE, "syed3");
    let signed_in_at = s.world.now();
    assert!(matches!(s.finish_sign_in(&sign_in).await, Ok(Outcome::SignedIn { .. })));

    // The sessions continue once they have had the settle time to pick up the new login.
    s.advance(secs(34)).await;
    assert_eq!(first.verdict(), None);
    s.advance(secs(1)).await;
    assert_eq!(first.verdict(), Some(wake("syed3")));
    assert_eq!(second.verdict(), Some(wake("syed3")));
    assert!(s.world.now() >= signed_in_at + secs(35));
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("syed3"));
    assert!(s.logged_line("claude-code: the login changed, so 2 sessions waiting at the usage limit check again"));
}

#[tokio::test]
async fn a_new_login_made_in_claude_code_with_room_wakes_a_waiting_session() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "personal", mins(180));
    out_until(&s, ANTHROPIC, "work", mins(120));
    let mut hook = s.start_hook(stop_failure("s1")).await;

    s.world.add_account(ANTHROPIC, "syed3");
    s.sign_in(CODE, "syed3").await;
    s.advance(secs(35)).await;

    assert_eq!(hook.verdict(), Some(wake("syed3")));
}

#[tokio::test]
async fn switching_by_hand_to_an_account_with_room_wakes_a_waiting_session_after_the_settle_time() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "personal", mins(180));
    out_until(&s, ANTHROPIC, "work", mins(120));
    let mut hook = s.start_hook(stop_failure("s1")).await;
    s.advance(mins(10)).await;

    s.world.set_used(ANTHROPIC, "work", 10.0, 0.0);
    s.use_account(CODE, "work").await.unwrap();
    s.advance(secs(34)).await;
    assert_eq!(hook.verdict(), None);
    s.advance(secs(1)).await;

    assert_eq!(hook.verdict(), Some(wake("work")));
}

#[tokio::test]
async fn a_new_login_that_is_out_too_leaves_the_wait_to_its_own_end() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "personal", mins(60));
    out_until(&s, ANTHROPIC, "work", mins(120));
    let mut hook = s.start_hook(stop_failure("s1")).await;

    s.world.add_account(ANTHROPIC, "syed3");
    out_until(&s, ANTHROPIC, "syed3", mins(90));
    s.sign_in(CODE, "syed3").await;
    s.advance(mins(5)).await;
    assert_eq!(hook.verdict(), None);

    s.advance(mins(56) + secs(35)).await;

    assert_eq!(hook.verdict(), Some(wake("personal")));
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("personal"));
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
