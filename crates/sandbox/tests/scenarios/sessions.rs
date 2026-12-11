//! The session API as a host uses it: a turn end, the progress while its verdict waits, and the verdict,
//! `continue` or `done` with its reason. Hosts get the rules hotswap's own hooks get.

use hotswap_core::model::{App, Service};
use hotswap_core::output::messages;
use hotswap_protocol::accounts::AccountId;
use hotswap_protocol::reply::{Outcome, Progress};
use hotswap_protocol::request::Request;
use hotswap_protocol::session::{DoneReason, Session, TurnEnded, TurnOutcome};
use hotswap_protocol::settings::AutoSwapSetting;
use hotswap_sandbox::{Action, Reported, Scenario, codex_stop, environment, key, name, stop, stop_failure};
use jiff::Timestamp;

use crate::{limit_note, mins, out_until, secs};

const CODE: App = App::ClaudeCode;
const CODEX: App = App::Codex;
const ANTHROPIC: Service = Service::Anthropic;
const OPENAI: Service = Service::OpenAi;

/// A turn end as a host may report it: the session's ID, and nothing it may leave out.
fn host_turn(app: App, outcome: TurnOutcome, session: &str) -> TurnEnded {
    TurnEnded {
        app: app.into(),
        session: Session {
            id: session.to_owned(),
            transcript_path: None,
            cwd: None,
        },
        outcome,
        waits: true,
        app_pid: None,
        environment: None,
        remote: false,
    }
}

/// A Codex turn end from a host that waits for its verdict.
fn codex_host_stop(thread: &str) -> TurnEnded {
    TurnEnded {
        waits: true,
        ..codex_stop(thread)
    }
}

/// `continue` on the app's account, with the plain wake message. Only Codex needs a new process.
fn wake_on(app: App, account: &str, switched: bool) -> Outcome {
    Outcome::Continue {
        message: messages::wake(&name(account)),
        account: AccountId {
            key: key(app.service(), account).to_string(),
            name: account.to_owned(),
        },
        switched,
        restart: app == CODEX,
    }
}

fn done(reason: DoneReason) -> Outcome {
    Outcome::Done { reason }
}

/// A verdict that came with no progress before it.
fn at_once(verdict: Outcome) -> Reported {
    Reported {
        progress: Vec::new(),
        verdict,
    }
}

fn settling(until: Timestamp) -> Progress {
    Progress::Settling { until: until.into() }
}

fn waiting(until: Timestamp, back_at: Timestamp) -> Progress {
    Progress::Waiting {
        until: until.into(),
        back_at: back_at.into(),
    }
}

/// The threads Codex's own daemon was asked to continue.
fn codex_continued(s: &Scenario) -> usize {
    s.world
        .actions()
        .iter()
        .filter(|action| matches!(action, Action::ContinuedThread { .. }))
        .count()
}

async fn auto_swap_off(s: &mut Scenario) {
    let reply = s
        .request(Request::SettingsSetAutoSwap {
            app: None,
            value: AutoSwapSetting::Off,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
}

// What a turn end carries.

#[tokio::test]
async fn a_turn_end_needs_only_the_app_the_session_and_how_the_turn_ended() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    let failed_at = s.world.now();

    let failed = s.report(host_turn(CODE, TurnOutcome::UsageLimit, "h1")).await;
    let ended = s.report(host_turn(CODE, TurnOutcome::Completed, "h1")).await;

    assert_eq!(
        failed,
        Reported {
            progress: vec![settling(failed_at + secs(35))],
            verdict: wake_on(CODE, "work", true),
        }
    );
    assert_eq!(ended, at_once(done(DoneReason::NothingToDo)));
}

// The same rules as for hotswap's own hooks.

#[tokio::test]
async fn a_completed_turn_that_ended_on_a_usage_limit_note_counts_as_a_limit_once() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    s.world.append_transcript("s1", &limit_note("n1"));

    assert_eq!(s.report(stop("s1")).await.verdict, wake_on(CODE, "work", true));
    s.advance(mins(1)).await;
    assert_eq!(s.report(stop("s1")).await, at_once(done(DoneReason::NothingToDo)));
}

#[tokio::test]
async fn a_session_whose_environment_bypasses_the_saved_login_is_done_at_once_and_nothing_is_read() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    let calls = s.world.usage_calls(ANTHROPIC, "personal");
    let bypassed = TurnEnded {
        environment: environment(&["HOME", "ANTHROPIC_API_KEY"]),
        ..stop_failure("s1")
    };

    assert_eq!(s.report(bypassed).await, at_once(done(DoneReason::SetupProblem)));
    assert_eq!(s.world.usage_calls(ANTHROPIC, "personal"), calls);
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("personal"));
    assert!(!s.logged_text("limit hit"));

    let plain = TurnEnded {
        environment: environment(&["HOME", "PATH"]),
        ..stop_failure("s1")
    };
    assert_eq!(s.report(plain).await.verdict, wake_on(CODE, "work", true));
}

// The verdict.

#[tokio::test]
async fn continue_names_the_active_account_and_whether_hotswap_switched_since_the_failure() {
    let mut s = Scenario::two(CODE).await;

    // A first failure on an account with room tries again on it, at once.
    assert_eq!(
        s.report(stop_failure("s1")).await,
        at_once(wake_on(CODE, "personal", false))
    );

    s.advance(mins(1)).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    assert_eq!(s.report(stop_failure("s1")).await.verdict, wake_on(CODE, "work", true));
}

#[tokio::test]
async fn a_limit_with_auto_swap_off_is_done_because_auto_swap_is_off() {
    let mut s = Scenario::two(CODE).await;
    auto_swap_off(&mut s).await;
    assert_eq!(
        s.report(stop_failure("s1")).await,
        at_once(done(DoneReason::AutoSwapOff))
    );
}

#[tokio::test]
async fn a_limit_with_one_saved_login_is_done_because_there_are_too_few_accounts() {
    let mut s = Scenario::with_accounts(CODE, &["work"]).await;
    assert_eq!(
        s.report(stop_failure("s1")).await,
        at_once(done(DoneReason::TooFewAccounts))
    );
}

#[tokio::test]
async fn a_limit_with_no_account_back_before_the_hook_times_out_waits_as_long_as_it_may_and_is_done_with_no_account_back()
 {
    let mut s = Scenario::two(CODE).await;
    let failed_at = s.world.now();
    s.world.set_used(ANTHROPIC, "personal", 0.0, 100.0);
    s.world.set_used(ANTHROPIC, "work", 0.0, 100.0);
    let reported = s.report(stop_failure("s1")).await;
    assert_eq!(reported.verdict, done(DoneReason::NoAccountBack));
    assert!(matches!(
        reported.progress.as_slice(),
        [Progress::Waiting { until, .. }] if *until == (failed_at + mins(6 * 60 - 5)).into()
    ));
}

#[tokio::test]
async fn a_limit_on_a_login_hotswap_cannot_name_is_done_because_it_cannot_switch_safely() {
    let mut s = Scenario::two(CODE).await;
    s.world.add_account(ANTHROPIC, "stranger");
    s.world.sign_in(CODE, "stranger");
    s.world.set_unreachable(ANTHROPIC, true);
    assert_eq!(
        s.report(stop_failure("s1")).await,
        at_once(done(DoneReason::CannotSwitchSafely))
    );
}

#[tokio::test]
async fn a_limit_whose_switch_fails_is_done_because_the_switch_failed() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    s.world.fail_login_writes(CODE);

    assert_eq!(
        s.report(stop_failure("s1")).await,
        at_once(done(DoneReason::SwitchFailed))
    );
    assert!(s.logged_text("claude-code: limit hit on personal, and the switch failed"));
}

#[tokio::test]
async fn failures_in_a_burst_are_woken_once_and_the_rest_are_done_as_woken_recently() {
    let mut s = Scenario::two(CODE).await;
    s.use_account(CODE, "work").await.unwrap();
    let switched_at = s.world.now();
    let mut first = s.start_request(Request::SessionTurnEnded(stop_failure("s1"))).await;
    s.advance(secs(5)).await;
    let mut second = s.start_request(Request::SessionTurnEnded(stop_failure("s1"))).await;

    s.advance(secs(30)).await;

    assert_eq!(first.progress(), [settling(switched_at + secs(35))]);
    assert_eq!(first.answer(), Some(Ok(wake_on(CODE, "work", false))));
    assert_eq!(second.answer(), Some(Ok(done(DoneReason::WokenRecently))));
}

#[tokio::test]
async fn a_wake_whose_account_logged_out_meanwhile_is_done_because_the_account_is_unknown() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    let mut pending = s.start_request(Request::SessionTurnEnded(stop_failure("s1"))).await;

    s.world.log_out(CODE);
    s.login_file_changed(CODE).await;
    s.advance(secs(35)).await;

    assert_eq!(pending.answer(), Some(Ok(done(DoneReason::AccountUnknown))));
}

// Progress before the verdict.

#[tokio::test]
async fn a_wake_held_for_the_settle_time_says_when_it_goes_out_and_again_when_a_switch_moves_it() {
    let mut s = Scenario::two(CODE).await;
    s.use_account(CODE, "work").await.unwrap();
    let first_switch = s.world.now();
    s.advance(secs(10)).await;
    let mut pending = s.start_request(Request::SessionTurnEnded(stop_failure("s1"))).await;
    assert_eq!(pending.progress(), [settling(first_switch + secs(35))]);
    s.advance(secs(10)).await;
    s.use_account(CODE, "personal").await.unwrap();
    let second_switch = s.world.now();

    s.advance(secs(35)).await;

    assert_eq!(
        pending.progress(),
        [settling(first_switch + secs(35)), settling(second_switch + secs(35))]
    );
    assert_eq!(pending.answer(), Some(Ok(wake_on(CODE, "personal", true))));
}

#[tokio::test]
async fn a_wait_says_when_it_decides_again_and_when_the_first_account_is_back_then_settles_after_its_switch() {
    let mut s = Scenario::two(CODE).await;
    let failed_at = s.world.now();
    out_until(&s, ANTHROPIC, "personal", mins(180));
    out_until(&s, ANTHROPIC, "work", mins(60));

    let reported = s.report(stop_failure("s1")).await;

    // The wait outlasts the hour a failure is kept, and the verdict still says hotswap switched.
    assert_eq!(
        reported,
        Reported {
            progress: vec![
                waiting(failed_at + mins(61), failed_at + mins(60)),
                settling(failed_at + mins(61) + secs(35)),
            ],
            verdict: wake_on(CODE, "work", true),
        }
    );
}

#[tokio::test]
async fn a_wait_that_ends_with_no_account_back_is_done_with_no_account_back() {
    let mut s = Scenario::two(CODE).await;
    let failed_at = s.world.now();
    out_until(&s, ANTHROPIC, "personal", mins(60));
    out_until(&s, ANTHROPIC, "work", mins(90));
    let mut pending = s.start_request(Request::SessionTurnEnded(stop_failure("s1"))).await;
    // The service extends both limits meanwhile.
    out_until(&s, ANTHROPIC, "personal", mins(180));
    out_until(&s, ANTHROPIC, "work", mins(180));

    s.advance(mins(61)).await;

    assert_eq!(
        pending.progress(),
        [waiting(failed_at + mins(61), failed_at + mins(60))]
    );
    assert_eq!(pending.answer(), Some(Ok(done(DoneReason::NoAccountBack))));
}

#[tokio::test]
async fn turning_auto_swap_off_ends_a_wait_as_done_because_auto_swap_is_off() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "personal", mins(60));
    out_until(&s, ANTHROPIC, "work", mins(60));
    let mut pending = s.start_request(Request::SessionTurnEnded(stop_failure("s1"))).await;

    auto_swap_off(&mut s).await;

    assert_eq!(pending.answer(), Some(Ok(done(DoneReason::AutoSwapOff))));
}

// A client that doesn't wait.

#[tokio::test]
async fn without_waits_a_limit_is_handed_off_at_once_and_its_wake_is_left_for_the_next_turn_end() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    let failed_at = s.world.now();
    let handed_off = TurnEnded {
        waits: false,
        ..stop_failure("s1")
    };

    assert_eq!(s.report(handed_off).await, at_once(done(DoneReason::HandedOff)));
    assert_eq!(s.world.now(), failed_at);
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    assert!(s.engine().state().left_wakes.contains_key("s1"));

    s.advance(mins(2)).await;
    assert_eq!(s.report(stop("s1")).await.verdict, wake_on(CODE, "work", true));
}

#[tokio::test]
async fn without_waits_a_completed_turn_is_handed_off_whatever_it_leads_to() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    s.world.append_transcript("s1", &limit_note("n1"));
    let handed_off = TurnEnded {
        waits: false,
        ..stop("s1")
    };

    // The note counts as a limit, whose wake is left.
    assert_eq!(s.report(handed_off.clone()).await, at_once(done(DoneReason::HandedOff)));
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    // A turn end that can't take the left wake leaves it in place.
    s.advance(mins(2)).await;
    assert_eq!(s.report(handed_off).await, at_once(done(DoneReason::HandedOff)));
    assert!(s.engine().state().left_wakes.contains_key("s1"));
    assert_eq!(s.report(stop("s1")).await.verdict, wake_on(CODE, "work", true));
}

#[tokio::test]
async fn without_waits_a_codex_limit_is_handed_off_and_codex_continues_the_thread_itself() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.hit_codex_limit("t1");

    assert_eq!(s.report(codex_stop("t1")).await, at_once(done(DoneReason::HandedOff)));
    s.advance(secs(10)).await;

    assert_eq!(codex_continued(&s), 1);
}

// Codex sessions a host runs.

#[tokio::test]
async fn a_codex_thread_due_a_continuation_continues_at_once_in_a_new_process() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.hit_codex_limit("t1");
    let ended_at = s.world.now();

    let reported = s.report(codex_host_stop("t1")).await;

    assert_eq!(reported, at_once(wake_on(CODEX, "work", true)));
    assert_eq!(s.world.now(), ended_at, "nothing waits for Codex's daemon");
    assert_eq!(s.world.actions(), [Action::WroteLogin(CODEX), Action::RestartDaemon]);
    assert!(s.engine().state().continued_threads.contains_key("t1"));
    assert!(s.logged_text("codex: thread t1 continues on work"));
    s.advance(mins(1)).await;
    assert_eq!(codex_continued(&s), 0, "codex queue is never run");
}

#[tokio::test]
async fn a_codex_thread_continues_once_per_switch() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.hit_codex_limit("t1");
    assert_eq!(
        s.report(codex_host_stop("t1")).await.verdict,
        wake_on(CODEX, "work", true)
    );
    s.advance(secs(30)).await;

    // The continued turn hits a limit too, and the account it is on still has room.
    s.world.hit_codex_limit("t1");
    assert_eq!(
        s.report(codex_host_stop("t1")).await,
        at_once(done(DoneReason::NothingToDo))
    );
}

#[tokio::test]
async fn a_codex_turn_reported_as_a_usage_limit_counts_without_a_marker() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);

    let reported = s.report(host_turn(CODEX, TurnOutcome::UsageLimit, "t1")).await;

    assert_eq!(reported, at_once(wake_on(CODEX, "work", true)));
}

#[tokio::test]
async fn a_codex_thread_that_stopped_after_an_earlier_switch_continues_without_a_new_switch() {
    let mut s = Scenario::two(CODEX).await;
    // A process keeps the account it started with, so a thread can stop on the old one after a switch.
    s.use_account(CODEX, "work").await.unwrap();
    s.advance(mins(30)).await;
    s.world.hit_codex_limit("t1");

    assert_eq!(
        s.report(codex_host_stop("t1")).await,
        at_once(wake_on(CODEX, "work", false))
    );
}

#[tokio::test]
async fn a_codex_turn_that_ended_normally_is_done_with_nothing_to_do() {
    let mut s = Scenario::two(CODEX).await;
    assert_eq!(
        s.report(codex_host_stop("t1")).await,
        at_once(done(DoneReason::NothingToDo))
    );
}

#[tokio::test]
async fn a_codex_thread_is_done_without_a_continuation_while_every_account_is_out() {
    let mut s = Scenario::two(CODEX).await;
    s.use_account(CODEX, "work").await.unwrap();
    s.advance(mins(1)).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.set_used(OPENAI, "work", 100.0, 20.0);
    s.world.hit_codex_limit("t1");

    assert_eq!(
        s.report(codex_host_stop("t1")).await,
        at_once(done(DoneReason::NoAccountWithRoom))
    );
    assert!(!s.engine().state().continued_threads.contains_key("t1"));
}

#[tokio::test]
async fn a_codex_limit_with_auto_swap_off_is_done_because_auto_swap_is_off() {
    let mut s = Scenario::two(CODEX).await;
    auto_swap_off(&mut s).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.hit_codex_limit("t1");

    assert_eq!(
        s.report(codex_host_stop("t1")).await,
        at_once(done(DoneReason::AutoSwapOff))
    );
    assert_eq!(s.world.active_handle(CODEX).as_deref(), Some("personal"));
}

// Closing the connection.

#[tokio::test]
async fn a_host_that_closes_its_connection_cancels_its_held_wake() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    drop(s.start_request(Request::SessionTurnEnded(stop_failure("s1"))).await);

    s.advance(secs(40)).await;

    // The wake never went out, so the next one isn't held back as too soon. This failure was on the
    // account the switch moved to, so nothing switched since.
    assert_eq!(
        s.report(stop_failure("s1")).await,
        at_once(wake_on(CODE, "work", false))
    );
}

#[tokio::test]
async fn a_host_that_closes_its_connection_cancels_its_wait() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "personal", mins(180));
    out_until(&s, ANTHROPIC, "work", mins(60));
    drop(s.start_request(Request::SessionTurnEnded(stop_failure("s1"))).await);

    s.advance(mins(62)).await;

    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("personal"));
    assert!(!s.logged_text("an account is back"));
}
