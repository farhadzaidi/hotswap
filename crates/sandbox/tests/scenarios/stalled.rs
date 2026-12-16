//! Stalled Codex threads: a thread that stopped at a limit with no account to continue on continues
//! whenever an account becomes usable, unless it ran again some other way meanwhile.

use hotswap_core::model::{App, Service};
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::AutoSwapSetting;
use hotswap_sandbox::{Scenario, codex_stop};
use jiff::{SignedDuration, Timestamp};

use crate::{continued_threads, mins, out_until, secs};

const CODEX: App = App::Codex;
const OPENAI: Service = Service::OpenAi;

/// Codex with `work` and `personal` saved, `personal` active, both out until `back_in` from now, and thread
/// `t1` stopped at a limit with no account to continue on. Returns when the accounts are back.
async fn stalled(back_in: SignedDuration) -> (Scenario, Timestamp) {
    let mut s = Scenario::two(CODEX).await;
    let back = s.world.now() + back_in;
    out_until(&s, OPENAI, "personal", back_in);
    out_until(&s, OPENAI, "work", back_in);
    s.world.hit_codex_limit("t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(60)).await;
    assert!(continued_threads(&s).is_empty(), "every account is out");
    (s, back)
}

/// Lets time pass until `at`.
async fn until(s: &mut Scenario, at: Timestamp) {
    s.advance(at.duration_since(s.world.now())).await;
}

#[tokio::test]
async fn a_stalled_thread_continues_after_a_switch_by_hand() {
    let (mut s, _) = stalled(SignedDuration::from_hours(4)).await;
    s.world.set_used(OPENAI, "work", 10.0, 20.0);

    s.use_account(CODEX, "work").await.unwrap();
    s.advance(secs(10)).await;

    assert_eq!(continued_threads(&s), ["t1"]);
    assert!(s.logged_line("codex: the active account changed, so 1 threads that stopped at a usage limit continue"));
}

#[tokio::test]
async fn a_stalled_thread_continues_after_a_new_login_with_room() {
    let (mut s, _) = stalled(SignedDuration::from_hours(4)).await;
    s.world.add_account(OPENAI, "spare");

    s.sign_in(CODEX, "spare").await;
    s.advance(secs(1)).await;

    assert_eq!(continued_threads(&s), ["t1"]);
    assert!(s.logged_line("codex: continued thread t1 on spare"));
    assert!(s.logged_line("codex: a new login has room, so 1 threads that stopped at a usage limit continue"));
}

#[tokio::test]
async fn a_stalled_thread_continues_a_minute_after_an_account_is_back() {
    let (mut s, back) = stalled(mins(30)).await;
    until(&mut s, back).await;
    // The service reports the window reset.
    s.world.set_used(OPENAI, "work", 0.0, 20.0);
    s.world.set_used(OPENAI, "personal", 0.0, 20.0);
    until(&mut s, back + mins(1) - secs(1)).await;
    assert_eq!(
        continued_threads(&s).len(),
        0,
        "the check waits a minute past the reset"
    );

    s.advance(secs(1)).await;

    assert_eq!(continued_threads(&s), ["t1"]);
    assert!(s.logged_line("codex: an account's windows reset, so 1 threads that stopped at a usage limit continue"));
}

#[tokio::test]
async fn at_the_reset_time_an_active_account_still_out_is_switched_off() {
    let (mut s, back) = stalled(mins(30)).await;
    until(&mut s, back).await;
    s.world.set_used(OPENAI, "work", 0.0, 20.0);
    out_until(&s, OPENAI, "personal", SignedDuration::from_hours(3));

    until(&mut s, back + mins(1)).await;
    s.advance(secs(10)).await;

    assert_eq!(s.world.active_handle(CODEX).as_deref(), Some("work"));
    assert_eq!(continued_threads(&s), ["t1"]);
}

#[tokio::test]
async fn a_list_that_reads_the_active_account_out_switches_and_continues_the_stalled_threads() {
    let (mut s, _) = stalled(SignedDuration::from_hours(4)).await;
    // The service reports work back before its last reading said it would be.
    s.world.set_used(OPENAI, "work", 10.0, 20.0);

    s.list(Some(CODEX)).await;
    s.advance(secs(10)).await;

    assert_eq!(s.world.active_handle(CODEX).as_deref(), Some("work"));
    assert!(s.logged_line("codex: early switch, the active account is out: personal -> work"));
    assert_eq!(continued_threads(&s), ["t1"]);
    assert!(s.logged_line("codex: the active account changed, so 1 threads that stopped at a usage limit continue"));
}

#[tokio::test]
async fn a_thread_that_ran_again_since_its_limit_is_no_longer_stalled() {
    let (mut s, _) = stalled(SignedDuration::from_hours(4)).await;
    // You resumed the thread yourself, and its next turn started.
    s.world.append_rollout(
        "t1",
        &format!(
            r#"{{"timestamp":"{}","type":"event_msg","payload":{{"type":"task_started","turn_id":"next"}}}}"#,
            s.world.now()
        ),
    );
    s.watchers_report().await;
    s.world.set_used(OPENAI, "work", 10.0, 20.0);

    s.use_account(CODEX, "work").await.unwrap();
    s.advance(secs(10)).await;

    assert_eq!(continued_threads(&s).len(), 0);
    assert!(s.logged_line("codex: thread t1 ran again since its usage limit, so it isn't continued"));
    let planned = "so 1 threads that stopped at a usage limit continue";
    assert_eq!(s.log_count(planned), 1);
    s.use_account(CODEX, "personal").await.unwrap();
    s.advance(secs(10)).await;
    assert_eq!(s.log_count(planned), 1, "it isn't stalled any more");
}

#[tokio::test]
async fn with_auto_swap_off_a_switch_continues_no_stalled_thread_and_no_reset_time_is_watched() {
    let (mut s, _) = stalled(mins(30)).await;
    let set = s
        .request(Request::SettingsSetAutoSwap {
            app: None,
            value: AutoSwapSetting::Off,
        })
        .await;
    assert!(set.is_ok(), "{set:?}");
    s.world.set_used(OPENAI, "work", 10.0, 20.0);

    s.use_account(CODEX, "work").await.unwrap();
    s.advance(mins(40)).await;

    assert_eq!(continued_threads(&s).len(), 0);
}
