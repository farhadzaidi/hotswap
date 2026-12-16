//! Codex auto-swap: the check at a turn end, the switch, continuing a thread that stopped at a limit, and
//! limits that Codex records in a rollout without running its hook.

use hotswap_core::model::{App, Service};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::AutoSwapSetting;
use hotswap_protocol::settings::EarlySwitch;
use hotswap_sandbox::{Action, Scenario, Verdict, World, codex_limit_line, codex_stop};
use jiff::SignedDuration;

use crate::secs;

const CODEX: App = App::Codex;
const OPENAI: Service = Service::OpenAi;

/// The thread's turn reaches a usage limit, which Codex records in its rollout.
fn hit_limit(s: &Scenario, thread: &str) {
    s.world.hit_codex_limit(thread);
}

/// The thread's turn ends normally.
fn turn_done(s: &Scenario, thread: &str) {
    s.world.append_rollout(
        thread,
        &format!(
            r#"{{"timestamp":"{}","type":"event_msg","payload":{{"type":"task_complete"}}}}"#,
            s.world.now()
        ),
    );
}

/// The thread's next turn starts.
fn turn_started(s: &Scenario, thread: &str) {
    s.world.append_rollout(
        thread,
        &format!(
            r#"{{"timestamp":"{}","type":"event_msg","payload":{{"type":"task_started","turn_id":"next"}}}}"#,
            s.world.now()
        ),
    );
}

/// Early switches off, so only a limit makes a turn end read usage.
async fn without_early_switches(s: &mut Scenario) {
    let set = s
        .request(Request::SettingsSetDebug {
            log: None,
            early_switch: Some(EarlySwitch::Off),
        })
        .await;
    assert!(set.is_ok(), "{set:?}");
}

fn active(s: &Scenario) -> Option<String> {
    s.world.active_handle(CODEX)
}

fn continued(s: &Scenario) -> Vec<(String, String)> {
    s.world
        .actions()
        .into_iter()
        .filter_map(|action| match action {
            Action::ContinuedThread { thread, message } => Some((thread, message)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_limit_on_an_out_account_switches_restarts_the_daemon_and_continues_the_thread_ten_seconds_later() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, "t1");

    assert_eq!(s.hook(codex_stop("t1")).await, Verdict::Done);

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert_eq!(s.world.actions(), [Action::WroteLogin(CODEX), Action::RestartDaemon]);
    assert!(s.logged_line("codex: limit hit, the active account is out: personal -> work"));
    s.advance(secs(9)).await;
    assert_eq!(continued(&s).len(), 0);

    s.advance(secs(1)).await;

    let [(thread, message)] = &continued(&s)[..] else {
        panic!("expected one continuation, got {:?}", continued(&s));
    };
    assert_eq!(thread, "t1");
    assert!(message.starts_with(
        "[hotswap] A usage limit may have interrupted your last turn. Your current account, work, has usage available."
    ));
    assert!(s.logged_line("codex: continued thread t1 on work"));
}

/// Nine hours on, so the saved logins' access tokens have expired while Codex has renewed its own, and
/// hotswap can't tell whether the Codex app runs.
async fn expired_and_unsure_whether_the_app_runs() -> Scenario {
    let mut s = Scenario::two(CODEX).await;
    s.advance(SignedDuration::from_hours(9)).await;
    s.world.renew_active(CODEX);
    s.world.open_app(CODEX);
    s.world.fail_running_checks(CODEX);
    s
}

#[tokio::test]
async fn a_limit_checks_whether_the_app_runs_before_renewing_another_login_to_switch_to() {
    let mut s = expired_and_unsure_whether_the_app_runs().await;
    let work = s.world.saved_login(CODEX, "work").unwrap();
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, "t1");

    s.hook(codex_stop("t1")).await;

    assert!(s.logged_text("couldn't tell whether the app runs"));
    assert_eq!(s.switches(CODEX), 0);
    assert!(s.world.saved_login(CODEX, "work").unwrap().same_as(&work));
}

#[tokio::test]
async fn an_early_check_checks_whether_the_app_runs_before_renewing_another_login_to_switch_to() {
    let mut s = expired_and_unsure_whether_the_app_runs().await;
    let work = s.world.saved_login(CODEX, "work").unwrap();
    s.world.set_used(OPENAI, "personal", 92.0, 20.0);

    s.hook(codex_stop("t1")).await;

    // Unrenewed, work's usage is unknown, which an early switch doesn't move to.
    assert!(s.logged_text("and no other account is better"));
    assert_eq!(s.switches(CODEX), 0);
    assert!(s.world.saved_login(CODEX, "work").unwrap().same_as(&work));
}

#[tokio::test]
async fn a_switch_quits_a_running_codex_app_and_reopens_it_after_the_daemon_restarts() {
    let mut s = Scenario::two(CODEX).await;
    s.world.open_app(CODEX);
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, "t1");

    s.hook(codex_stop("t1")).await;

    assert_eq!(
        s.world.actions(),
        [
            Action::Quit(CODEX),
            Action::WroteLogin(CODEX),
            Action::RestartDaemon,
            Action::Open(CODEX)
        ]
    );
}

#[tokio::test]
async fn a_daemon_that_fails_to_restart_is_logged_with_what_to_run() {
    let mut s = Scenario::two(CODEX).await;
    s.world.fail_restore(CODEX);
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, "t1");

    s.hook(codex_stop("t1")).await;

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert!(s.world.log_lines().iter().any(|line| {
        line.contains(
            "codex: couldn't restart Codex's background process; restart it with codex app-server daemon restart",
        )
    }));
}

#[tokio::test]
async fn a_limit_skips_the_spacing_and_reads_the_active_account_fresh() {
    let mut s = Scenario::two(CODEX).await;
    turn_done(&s, "t1");
    s.hook(codex_stop("t1")).await;
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 1);

    s.advance(secs(5)).await;
    turn_done(&s, "t2");
    s.hook(codex_stop("t2")).await;
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 1);

    hit_limit(&s, "t2");
    s.hook(codex_stop("t2")).await;
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 2);
}

#[tokio::test]
async fn at_the_early_percentage_a_turn_end_switches_without_continuing_anything() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 92.0, 20.0);
    turn_done(&s, "t1");

    assert_eq!(s.hook(codex_stop("t1")).await, Verdict::Done);
    s.advance(secs(60)).await;

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert!(s.logged_line("codex: early switch, the active account is near its limit: personal -> work"));
    assert_eq!(continued(&s).len(), 0);
}

#[tokio::test]
async fn the_early_check_runs_at_most_every_five_minutes() {
    let mut s = Scenario::two(CODEX).await;
    s.hook(codex_stop("t1")).await;
    s.advance(SignedDuration::from_mins(4)).await;
    s.hook(codex_stop("t2")).await;
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 1);

    s.advance(SignedDuration::from_mins(1)).await;
    s.hook(codex_stop("t1")).await;
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 2);
}

#[tokio::test]
async fn with_the_early_switch_off_a_limit_still_switches_off_an_out_account() {
    let mut s = Scenario::two(CODEX).await;
    s.request(Request::SettingsSetDebug {
        log: None,
        early_switch: Some(EarlySwitch::Off),
    })
    .await
    .unwrap();
    s.world.set_used(OPENAI, "personal", 95.0, 0.0);
    s.hook(codex_stop("t1")).await;
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 0);

    s.world.set_used(OPENAI, "personal", 100.0, 0.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;

    assert_eq!(active(&s).as_deref(), Some("work"));
}

#[tokio::test]
async fn a_thread_continues_once_per_switch() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(10)).await;
    assert_eq!(continued(&s).len(), 1);

    // The continued turn hits the limit on the new account too; no other account has room.
    s.world.set_used(OPENAI, "work", 100.0, 20.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(60)).await;
    assert_eq!(continued(&s).len(), 1);

    // Once an account is back and hotswap switches to it, the thread continues again.
    s.world.set_used(OPENAI, "personal", 10.0, 20.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(10)).await;
    assert_eq!(active(&s).as_deref(), Some("personal"));
    assert_eq!(continued(&s).len(), 2);
}

#[tokio::test]
async fn nothing_continues_while_every_account_is_out() {
    let mut s = Scenario::two(CODEX).await;
    s.use_account(CODEX, "work").await.unwrap();
    s.advance(secs(60)).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.set_used(OPENAI, "work", 100.0, 20.0);
    hit_limit(&s, "t1");

    s.hook(codex_stop("t1")).await;
    s.advance(secs(60)).await;

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert_eq!(continued(&s).len(), 0);
    assert!(s.logged_line("codex: thread t1 isn't continued: the active account has no room"));
}

#[tokio::test]
async fn a_thread_that_stopped_after_an_earlier_switch_continues_on_the_account_with_room() {
    let mut s = Scenario::two(CODEX).await;
    // A terminal session keeps the account it started with, so it can hit a limit after a switch.
    s.use_account(CODEX, "work").await.unwrap();
    s.advance(SignedDuration::from_mins(30)).await;
    hit_limit(&s, "t1");

    s.hook(codex_stop("t1")).await;
    s.advance(secs(1)).await;

    assert_eq!(continued(&s).len(), 1);
    assert_eq!(active(&s).as_deref(), Some("work"));
}

#[tokio::test]
async fn with_auto_swap_off_a_limit_reads_nothing_switches_nothing_and_continues_nothing() {
    let mut s = Scenario::two(CODEX).await;
    s.request(Request::SettingsSetAutoSwap {
        app: None,
        value: AutoSwapSetting::Off,
    })
    .await
    .unwrap();
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, "t1");

    s.hook(codex_stop("t1")).await;
    s.advance(secs(60)).await;

    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 0);
    assert_eq!(active(&s).as_deref(), Some("personal"));
    assert_eq!(continued(&s).len(), 0);
}

#[tokio::test]
async fn turning_auto_swap_off_before_the_continuation_cancels_it() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;

    s.request(Request::SettingsSetAutoSwap {
        app: None,
        value: AutoSwapSetting::Off,
    })
    .await
    .unwrap();
    s.advance(secs(60)).await;

    assert_eq!(continued(&s).len(), 0);
}

#[tokio::test]
async fn a_failed_continuation_logs_how_to_resume_the_thread_and_is_not_retried() {
    let mut s = Scenario::two(CODEX).await;
    s.world.fail_continue();
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, "t1");

    s.hook(codex_stop("t1")).await;
    s.advance(secs(10)).await;

    assert!(s.world.log_lines().iter().any(|line| {
        line.contains("codex: couldn't continue thread t1; continue it with codex resume t1 (no such thread)")
    }));
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(60)).await;
    assert!(s.engine().next_timer().is_none());
}

#[tokio::test]
async fn several_turn_ends_before_the_continuation_continue_the_thread_once() {
    let mut s = Scenario::with_accounts(CODEX, &["work", "home", "personal"]).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.set_used(OPENAI, "work", 30.0, 20.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(3)).await;
    s.hook(codex_stop("t1")).await;

    s.advance(secs(60)).await;

    assert_eq!(continued(&s).len(), 1);
}

#[tokio::test]
async fn a_switch_during_the_delay_moves_the_continuation_to_ten_seconds_after_it() {
    let mut s = Scenario::with_accounts(CODEX, &["work", "home", "personal"]).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.set_used(OPENAI, "home", 50.0, 20.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;
    assert_eq!(active(&s).as_deref(), Some("work"));
    s.advance(secs(5)).await;
    s.use_account(CODEX, "home").await.unwrap();

    s.advance(secs(9)).await;
    assert_eq!(continued(&s).len(), 0);
    s.advance(secs(1)).await;

    let [(_, message)] = &continued(&s)[..] else {
        panic!("expected one continuation");
    };
    assert!(message.contains("Your current account, home, has usage available."));
}

#[tokio::test]
async fn continued_threads_are_remembered_across_a_restart() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(10)).await;

    let mut s = s.restart();
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(60)).await;

    assert_eq!(continued(&s).len(), 1);
    assert!(s.engine().state().continued_threads.contains_key("t1"));
}

#[tokio::test]
async fn a_limit_marker_counts_once_however_many_turns_end_after_it() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 50.0, 20.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 1);

    for _ in 0..3 {
        s.advance(secs(30)).await;
        turn_done(&s, "t1");
        s.hook(codex_stop("t1")).await;
    }

    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 1);
}

#[tokio::test]
async fn a_turn_end_after_a_limit_in_an_earlier_turn_is_an_ordinary_one() {
    let mut s = Scenario::two(CODEX).await;
    without_early_switches(&mut s).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    // The limit's turn ran no hook; the thread then ran another turn, which ended normally.
    hit_limit(&s, "t1");
    s.advance(secs(30)).await;
    turn_started(&s, "t1");
    turn_done(&s, "t1");

    s.hook(codex_stop("t1")).await;
    s.advance(secs(60)).await;

    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 0);
    assert_eq!(active(&s).as_deref(), Some("personal"));
    assert_eq!(continued(&s).len(), 0);
}

#[tokio::test]
async fn a_newer_limit_marker_in_the_same_thread_counts_again() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 50.0, 20.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(30)).await;

    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;

    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 2);
}

#[tokio::test]
async fn a_handled_limit_marker_is_remembered_across_a_restart() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 50.0, 20.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;

    let mut s = s.restart();
    s.advance(secs(30)).await;
    turn_done(&s, "t1");
    s.hook(codex_stop("t1")).await;

    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 1);
}

#[tokio::test]
async fn a_continued_thread_is_not_continued_again_by_a_later_switch_over_its_old_marker() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, "t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(10)).await;
    assert_eq!(continued(&s).len(), 1);

    s.use_account(CODEX, "personal").await.unwrap();
    turn_done(&s, "t1");
    s.hook(codex_stop("t1")).await;
    s.advance(secs(60)).await;

    assert_eq!(continued(&s).len(), 1);
}

// A turn that fails at a usage limit runs no Codex hook, so the limit shows only in the thread's rollout.

/// A thread ID as Codex names one, which a rollout's file name carries.
const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
const OTHER_THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a54";

#[tokio::test]
async fn a_limit_in_a_rollout_without_a_turn_end_switches_and_continues_the_thread_once() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);

    hit_limit(&s, THREAD);
    s.watchers_report().await;

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert!(s.logged_line(&format!(
        "codex: thread {THREAD} stopped at a usage limit without a turn end"
    )));
    assert!(s.logged_line("codex: limit hit, the active account is out: personal -> work"));
    s.advance(secs(10)).await;
    let [(thread, message)] = &continued(&s)[..] else {
        panic!("expected one continuation, got {:?}", continued(&s));
    };
    assert_eq!(thread, THREAD);
    assert!(message.contains("Your current account, work, has usage available."));

    // Codex writes on; the limit stays in the rollout's tail.
    turn_done(&s, THREAD);
    s.watchers_report().await;
    s.advance(secs(60)).await;
    assert_eq!(continued(&s).len(), 1);
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 1);
}

#[tokio::test]
async fn a_rollout_whose_thread_ran_again_after_its_limit_switches_nothing() {
    let mut s = Scenario::two(CODEX).await;
    without_early_switches(&mut s).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, THREAD);
    turn_started(&s, THREAD);

    s.watchers_report().await;
    s.advance(secs(60)).await;

    assert_eq!(s.switches(CODEX), 0);
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 0);
    assert_eq!(continued(&s).len(), 0);
}

#[tokio::test]
async fn a_workspace_out_of_credits_counts_as_a_limit() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);

    let line = codex_limit_line(s.world.now(), "workspace_member_credits_depleted");
    s.world.append_rollout(THREAD, &line);
    s.watchers_report().await;

    assert_eq!(active(&s).as_deref(), Some("work"));
}

/// A thread an app server runs, whose rollouts Codex names with a suffix after the thread ID.
const SERVED_THREAD: &str = "01a2708e-60b0-7f11-989d-d188561db718";
const SERVED_ROLLOUT: &str =
    "rollout-2026-12-14T02-14-01-01a2708e-60b0-7f11-989d-d188561db718_01a27366-b91d-7961-b7c9-b654bbc18239.jsonl";
const SERVED_ROLLOUT_TOO: &str =
    "rollout-2026-12-14T02-14-01-01a2708e-60b0-7f11-989d-d188561db718_01a2737f-0c4e-7a32-8d1e-5f0b6c2d9e41.jsonl";

#[tokio::test]
async fn a_workspace_out_of_credits_in_a_rollout_named_with_a_suffix_switches_and_continues_its_thread() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);

    let line = codex_limit_line(s.world.now(), "workspace_member_credits_depleted");
    s.world.append_to_rollout(&World::rollout_named(SERVED_ROLLOUT), &line);
    s.watchers_report().await;

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert!(s.logged_line(&format!(
        "codex: thread {SERVED_THREAD} stopped at a usage limit without a turn end"
    )));
    s.advance(secs(10)).await;
    let threads: Vec<String> = continued(&s).into_iter().map(|(thread, _)| thread).collect();
    assert_eq!(threads, [SERVED_THREAD]);
}

#[tokio::test]
async fn a_limit_in_a_threads_second_rollout_counts_for_the_same_thread() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    let done = format!(
        r#"{{"timestamp":"{}","type":"event_msg","payload":{{"type":"task_complete"}}}}"#,
        s.world.now()
    );
    s.world.append_to_rollout(&World::rollout_named(SERVED_ROLLOUT), &done);
    s.watchers_report().await;
    assert_eq!(s.switches(CODEX), 0);

    let line = codex_limit_line(s.world.now(), "rate_limit_reached");
    s.world
        .append_to_rollout(&World::rollout_named(SERVED_ROLLOUT_TOO), &line);
    s.watchers_report().await;
    s.advance(secs(10)).await;

    assert_eq!(s.switches(CODEX), 1);
    let threads: Vec<String> = continued(&s).into_iter().map(|(thread, _)| thread).collect();
    assert_eq!(threads, [SERVED_THREAD]);
}

/// A file named like a rollout whose name doesn't say its thread.
const UNNAMED_ROLLOUT: &str = "rollout-2026-12-14T02-14-01.jsonl";

/// Codex's first entry in a rollout, which names its thread.
fn session_meta(thread: &str) -> String {
    format!(
        r#"{{"timestamp":"2026-12-14T02:14:01.512Z","type":"session_meta","payload":{{"id":"{thread}","session_id":"{thread}","originator":"codex_app_server"}}}}"#
    )
}

#[tokio::test]
async fn a_rollout_whose_name_says_no_thread_is_read_for_its_thread_in_its_first_line() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    let rollout = World::rollout_named(UNNAMED_ROLLOUT);
    s.world.append_to_rollout(&rollout, &session_meta(SERVED_THREAD));

    let line = codex_limit_line(s.world.now(), "workspace_member_credits_depleted");
    s.world.append_to_rollout(&rollout, &line);
    s.watchers_report().await;
    s.advance(secs(10)).await;

    assert_eq!(active(&s).as_deref(), Some("work"));
    let threads: Vec<String> = continued(&s).into_iter().map(|(thread, _)| thread).collect();
    assert_eq!(threads, [SERVED_THREAD]);
    assert!(!s.logged_text("couldn't tell which thread"));
}

#[tokio::test]
async fn a_rollout_neither_whose_name_nor_first_line_says_its_thread_is_logged_once() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    let rollout = World::rollout_named(UNNAMED_ROLLOUT);

    s.world
        .append_to_rollout(&rollout, r#"{"type":"response_item","payload":{}}"#);
    s.watchers_report().await;
    s.world
        .append_to_rollout(&rollout, &codex_limit_line(s.world.now(), "rate_limit_reached"));
    s.watchers_report().await;
    // A file that isn't named like a rollout isn't one, and says nothing.
    s.world.append_to_rollout(&World::rollout_named("notes.txt"), "{}");
    s.watchers_report().await;

    assert_eq!(
        s.log_count(&format!(
            "codex: couldn't tell which thread {} belongs to, so auto-swap at a usage limit may miss that thread",
            rollout.display()
        )),
        1
    );
    assert_eq!(s.log_count("couldn't tell which thread"), 1);
    assert_eq!(s.switches(CODEX), 0);
}

/// A thread that spawned a sub-agent, and the sub-agent's own thread.
const PARENT_THREAD: &str = "01a2766d-1d2c-7b30-9f6e-1c2b3a4d5e6f";
const SUBAGENT_THREAD: &str = "01a2767a-9b8c-7d6e-8f5a-4b3c2d1e0f9a";

/// Codex's first entry in a sub-agent's rollout: its source names the thread that spawned it.
fn subagent_meta(thread: &str, parent: &str) -> String {
    format!(
        r#"{{"timestamp":"2026-12-14T02:14:01.512Z","type":"session_meta","payload":{{"id":"{thread}","source":{{"subagent":{{"thread_spawn":{{"parent_thread_id":"{parent}","depth":1}}}}}},"originator":"codex_app_server"}}}}"#
    )
}

/// Codex with `personal` active and out, debug logging on, and a parent thread whose sub-agent has started.
async fn with_a_subagent() -> Scenario {
    let mut s = Scenario::two(CODEX).await;
    let set = s
        .request(Request::SettingsSetDebug {
            log: Some(true),
            early_switch: None,
        })
        .await;
    assert!(set.is_ok(), "{set:?}");
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.append_rollout(PARENT_THREAD, &session_meta(PARENT_THREAD));
    s.world
        .append_rollout(SUBAGENT_THREAD, &subagent_meta(SUBAGENT_THREAD, PARENT_THREAD));
    s.watchers_report().await;
    s
}

#[tokio::test]
async fn a_subagents_limit_switches_and_its_parent_continues_but_the_subagent_does_not() {
    let mut s = with_a_subagent().await;

    hit_limit(&s, SUBAGENT_THREAD);
    hit_limit(&s, PARENT_THREAD);
    s.watchers_report().await;
    s.advance(secs(10)).await;

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert_eq!(s.switches(CODEX), 1);
    let threads: Vec<String> = continued(&s).into_iter().map(|(thread, _)| thread).collect();
    assert_eq!(threads, [PARENT_THREAD]);
    let said = format!("codex: thread {SUBAGENT_THREAD} is a sub-agent, so its parent continues it");
    assert_eq!(s.log_count(&said), 1);
}

#[tokio::test]
async fn a_subagent_that_stopped_alone_switches_but_is_never_continued_or_stalled() {
    let mut s = with_a_subagent().await;

    hit_limit(&s, SUBAGENT_THREAD);
    s.hook(codex_stop(SUBAGENT_THREAD)).await;
    s.advance(secs(10)).await;

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert_eq!(continued(&s).len(), 0);
    // A later switch continues the stalled threads, and the sub-agent isn't one.
    s.world.set_used(OPENAI, "personal", 10.0, 20.0);
    s.use_account(CODEX, "personal").await.unwrap();
    s.advance(secs(10)).await;
    assert_eq!(continued(&s).len(), 0);
    assert!(!s.logged_text("threads that stopped at a usage limit continue"));
    let said = format!("codex: thread {SUBAGENT_THREAD} is a sub-agent, so its parent continues it");
    assert_eq!(s.log_count(&said), 1);
}

/// How many rollouts the daemon couldn't tell the thread of, as `doctor` reads it: no usage read.
async fn threadless_rollouts(s: &mut Scenario) -> u32 {
    let list = Request::AccountsList {
        apps: None,
        refresh: false,
        environment: None,
    };
    let Ok(Outcome::Accounts { accounts }) = s.request(list).await else {
        panic!("expected the accounts");
    };
    let mut counts = accounts.apps.iter().map(|entry| (entry.app, entry.threadless_rollouts));
    assert!(counts.clone().all(|(app, count)| app == CODEX.into() || count == 0));
    match counts.find_map(|(app, count)| (app == CODEX.into()).then_some(count)) {
        Some(count) => count,
        None => panic!("the snapshot has no Codex"),
    }
}

#[tokio::test]
async fn the_daemon_reports_the_rollouts_it_couldnt_tell_the_thread_of_since_it_started() {
    let mut s = Scenario::two(CODEX).await;
    assert_eq!(threadless_rollouts(&mut s).await, 0);

    let unread = r#"{"type":"response_item","payload":{}}"#;
    s.world
        .append_to_rollout(&World::rollout_named(UNNAMED_ROLLOUT), unread);
    s.world
        .append_to_rollout(&World::rollout_named("rollout-2026-12-14T02-15-00.jsonl"), unread);
    s.watchers_report().await;
    s.world
        .append_to_rollout(&World::rollout_named(UNNAMED_ROLLOUT), unread);
    s.watchers_report().await;
    assert_eq!(threadless_rollouts(&mut s).await, 2);

    let mut s = s.restart();
    assert_eq!(threadless_rollouts(&mut s).await, 0);
}

#[tokio::test]
async fn threads_that_hit_a_limit_together_switch_once_and_each_continue() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);

    hit_limit(&s, THREAD);
    hit_limit(&s, OTHER_THREAD);
    s.watchers_report().await;
    s.advance(secs(10)).await;

    assert_eq!(s.switches(CODEX), 1);
    let threads: Vec<String> = continued(&s).into_iter().map(|(thread, _)| thread).collect();
    assert_eq!(threads, [THREAD, OTHER_THREAD]);
}

#[tokio::test]
async fn a_limit_older_than_two_minutes_in_a_rollout_is_ignored() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);

    let old = s.world.now() - secs(121);
    s.world
        .append_rollout(THREAD, &codex_limit_line(old, "rate_limit_reached"));
    s.watchers_report().await;
    s.advance(secs(60)).await;

    assert_eq!(active(&s).as_deref(), Some("personal"));
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 0);
    assert_eq!(continued(&s).len(), 0);
}

#[tokio::test]
async fn a_limit_from_before_the_daemon_started_is_ignored_when_the_rollout_is_written_again() {
    let s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    // The daemon isn't running: the limit is recorded, and no one hears of it.
    hit_limit(&s, THREAD);
    let mut s = s.restart();
    s.advance(SignedDuration::from_mins(5)).await;

    turn_done(&s, THREAD);
    s.watchers_report().await;
    s.advance(secs(60)).await;

    assert_eq!(active(&s).as_deref(), Some("personal"));
    assert_eq!(continued(&s).len(), 0);
}

#[tokio::test]
async fn a_limit_the_rollout_watch_handled_is_not_handled_again_at_the_turn_end() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, THREAD);

    s.watchers_report().await;
    s.hook(codex_stop(THREAD)).await;
    s.advance(secs(60)).await;

    assert_eq!(s.switches(CODEX), 1);
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 1);
    assert_eq!(continued(&s).len(), 1);
}

#[tokio::test]
async fn a_limit_the_turn_end_handled_is_not_handled_again_by_the_rollout_watch() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    hit_limit(&s, THREAD);

    s.hook(codex_stop(THREAD)).await;
    s.watchers_report().await;
    s.advance(secs(60)).await;

    assert_eq!(s.switches(CODEX), 1);
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 1);
    assert_eq!(continued(&s).len(), 1);
}

#[tokio::test]
async fn a_limit_in_a_rollout_switches_and_continues_nothing_while_every_account_is_out() {
    let mut s = Scenario::two(CODEX).await;
    s.use_account(CODEX, "work").await.unwrap();
    s.advance(secs(60)).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.set_used(OPENAI, "work", 100.0, 20.0);

    hit_limit(&s, THREAD);
    s.watchers_report().await;
    s.advance(secs(60)).await;

    assert_eq!(s.switches(CODEX), 1);
    assert_eq!(active(&s).as_deref(), Some("work"));
    assert_eq!(continued(&s).len(), 0);
    assert!(s.logged_line(&format!(
        "codex: thread {THREAD} isn't continued: the active account has no room"
    )));
}

#[tokio::test]
async fn a_limit_in_a_rollout_does_nothing_with_auto_swap_off() {
    let mut s = Scenario::two(CODEX).await;
    s.request(Request::SettingsSetAutoSwap {
        app: None,
        value: AutoSwapSetting::Off,
    })
    .await
    .unwrap();
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);

    hit_limit(&s, THREAD);
    s.watchers_report().await;
    s.advance(secs(60)).await;

    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 0);
    assert_eq!(active(&s).as_deref(), Some("personal"));
    assert_eq!(continued(&s).len(), 0);
}
