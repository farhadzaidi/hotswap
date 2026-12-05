//! Sessions a host runs itself and holds while they run: the daemon leaves them to the host. It never
//! continues a held Codex thread through Codex's own daemon, while the host's own turn ends still get their
//! verdicts, and a turn end of a held session that wouldn't wait for its verdict is refused.

use hotswap_core::model::{App, Service};
use hotswap_protocol::accounts as api;
use hotswap_protocol::error::{ErrorCode, ErrorDetails};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_protocol::session::{DoneReason, SessionRef, TurnEnded, TurnOutcome};
use hotswap_protocol::settings::EarlySwitch;
use hotswap_sandbox::{Action, Reply, Scenario, codex_stop, headless, stop_failure};

use crate::secs;

const CODEX: App = App::Codex;
const OPENAI: Service = Service::OpenAi;

/// A thread ID as Codex names one, which a rollout's file name carries.
const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";

/// No thread was continued.
const NONE: [&str; 0] = [];

/// The Claude Code process that ran a headless session's hook.
const HEADLESS_PID: u32 = 4242;

fn hold_request(app: App, session: &str) -> Request {
    Request::SessionHold {
        app: app.into(),
        session: SessionRef { id: session.to_owned() },
    }
}

/// The threads Codex's own daemon was asked to continue.
fn continued(s: &Scenario) -> Vec<String> {
    s.world
        .actions()
        .into_iter()
        .filter_map(|action| match action {
            Action::ContinuedThread { thread, .. } => Some(thread),
            _ => None,
        })
        .collect()
}

fn active(s: &Scenario) -> Option<String> {
    s.world.active_handle(CODEX)
}

async fn debug_log(s: &mut Scenario) {
    let set = s
        .request(Request::SettingsSetDebug {
            log: Some(true),
            early_switch: None,
        })
        .await;
    assert!(set.is_ok(), "{set:?}");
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

/// The host's own report that the thread's turn failed at a usage limit, with its rollout, waiting for the
/// verdict.
fn host_usage_limit(thread: &str) -> TurnEnded {
    TurnEnded {
        outcome: TurnOutcome::UsageLimit,
        waits: true,
        ..codex_stop(thread)
    }
}

/// The host's own report that the thread's turn ended, with its rollout, waiting for the verdict.
fn host_completed(thread: &str) -> TurnEnded {
    TurnEnded {
        waits: true,
        ..codex_stop(thread)
    }
}

/// Whether the reply is the refusal of a turn end that doesn't wait, naming the `waits` field.
fn refused_for_not_waiting(reply: &Reply) -> bool {
    matches!(
        reply,
        Err(error) if error.code == ErrorCode::BadRequest
            && error.details == Some(ErrorDetails::BadRequest { field: String::from("waits") })
            && error.message.contains("a session a client holds")
    )
}

#[tokio::test]
async fn a_hold_is_answered_at_once_and_its_connection_stays_open_with_nothing_more_on_it() {
    let mut s = Scenario::two(CODEX).await;
    for (app, session) in [(App::ClaudeCode, "s1"), (CODEX, THREAD)] {
        let mut pending = s.start_request(hold_request(app, session)).await;

        assert_eq!(
            pending.answer(),
            Some(Ok(Outcome::SessionHeld {
                app: app.into(),
                session_id: session.to_owned(),
            }))
        );
        s.advance(secs(3600)).await;
        assert_eq!(
            pending.answer(),
            None,
            "nothing more comes, and the connection stays open"
        );
    }
}

#[tokio::test]
async fn a_desktop_session_cannot_be_held() {
    let mut s = Scenario::new();
    let reply = s.request(hold_request(App::ClaudeDesktop, "s1")).await;
    assert!(
        matches!(&reply, Err(error) if error.code == ErrorCode::NotSupported),
        "{reply:?}"
    );
}

#[tokio::test]
async fn a_holds_end_is_logged_as_soon_as_its_client_closes_the_connection() {
    let mut s = Scenario::new();
    debug_log(&mut s).await;
    let thread = s.hold(CODEX, THREAD).await;
    let session = s.hold(App::ClaudeCode, "s1").await;

    s.release(thread).await;

    assert!(s.logged_line(&format!("codex: thread {THREAD} is held by a client")));
    assert!(s.logged_line(&format!("codex: thread {THREAD} is no longer held by a client")));
    assert!(s.logged_line("claude-code: session s1 is held by a client"));
    assert!(
        !s.logged_text("session s1 is no longer held"),
        "a hold whose connection stays open goes on"
    );
    drop(session);
}

#[tokio::test]
async fn the_holds_that_end_as_the_daemon_stops_are_logged() {
    let mut s = Scenario::new();
    debug_log(&mut s).await;
    let thread = s.hold(CODEX, THREAD).await;
    let session = s.hold(App::ClaudeCode, "s1").await;

    let reply = s.request(Request::DaemonShutdown).await;

    assert_eq!(reply, Ok(Outcome::ShuttingDown));
    assert!(s.logged_line(&format!(
        "codex: thread {THREAD} is no longer held by a client, since the daemon stops"
    )));
    assert!(s.logged_line("claude-code: session s1 is no longer held by a client, since the daemon stops"));
    drop((thread, session));
}

#[tokio::test]
async fn stopping_the_daemon_closes_every_hold() {
    let mut s = Scenario::two(CODEX).await;
    let held = s.hold(CODEX, THREAD).await;

    let reply = s.request(Request::DaemonShutdown).await;

    assert_eq!(reply, Ok(Outcome::ShuttingDown));
    assert!(held.ended());
    assert_eq!(held.unread(), 0, "a hold hears nothing as the daemon stops");
}

#[tokio::test]
async fn a_held_thread_whose_limit_the_rollout_watch_finds_switches_but_is_not_continued_through_codex() {
    let mut s = Scenario::two(CODEX).await;
    without_early_switches(&mut s).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    let held = s.hold(CODEX, THREAD).await;

    s.world.hit_codex_limit(THREAD);
    s.watchers_report().await;
    s.advance(secs(60)).await;

    assert_eq!(active(&s).as_deref(), Some("work"), "the check still switches");
    assert_eq!(continued(&s), NONE);
    // The marker is handled, so the host's turn end over it is an ordinary one, which reads nothing.
    let reads = s.world.usage_calls(OPENAI, "work");
    let reported = s.report(host_completed(THREAD)).await;
    s.advance(secs(60)).await;
    assert_eq!(
        reported.verdict,
        Outcome::Done {
            reason: DoneReason::NothingToDo
        }
    );
    assert_eq!(s.world.usage_calls(OPENAI, "work"), reads);
    assert_eq!(continued(&s), NONE);
    drop(held);
}

#[tokio::test]
async fn a_held_sessions_turn_end_that_does_not_wait_is_refused_naming_waits_until_the_hold_ends() {
    let mut s = Scenario::new();
    let hooks = [
        (App::ClaudeCode, headless(stop_failure("s1"), HEADLESS_PID)),
        (CODEX, codex_stop(THREAD)),
    ];
    for (app, turn) in hooks {
        let held = s.hold(app, &turn.session.id).await;

        let refused = s.request(Request::SessionTurnEnded(turn.clone())).await;

        assert!(refused_for_not_waiting(&refused), "{app}: {refused:?}");
        drop(held);
        let handed_off = s.request(Request::SessionTurnEnded(turn)).await;
        assert_eq!(
            handed_off,
            Ok(Outcome::Done {
                reason: DoneReason::HandedOff
            }),
            "{app}: once the hold ends, the daemon follows up itself"
        );
    }
}

#[tokio::test]
async fn a_hook_left_in_a_held_thread_is_refused_and_changes_nothing_so_the_hosts_own_report_finds_the_limit() {
    let mut s = Scenario::two(CODEX).await;
    without_early_switches(&mut s).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    let held = s.hold(CODEX, THREAD).await;
    // The host left hotswap's hook in the thread. It reports the turn end without waiting, before the
    // rollout watch reports the limit.
    s.world.hit_codex_limit(THREAD);

    let hooked = s.request(Request::SessionTurnEnded(codex_stop(THREAD))).await;

    assert!(refused_for_not_waiting(&hooked), "{hooked:?}");
    assert_eq!(
        active(&s).as_deref(),
        Some("personal"),
        "the refused turn end switched nothing"
    );
    let reported = s.report(host_completed(THREAD)).await;
    assert!(
        matches!(
            &reported.verdict,
            Outcome::Continue { account: api::AccountId { name, .. }, restart: true, .. } if name == "work"
        ),
        "{reported:?}"
    );
    s.advance(secs(60)).await;
    assert_eq!(continued(&s), NONE, "only the host continues the thread");
    drop(held);
}

#[tokio::test]
async fn a_continuation_planned_before_its_thread_was_held_is_dropped_when_it_falls_due() {
    let mut s = Scenario::two(CODEX).await;
    debug_log(&mut s).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    s.world.hit_codex_limit(THREAD);
    s.watchers_report().await;
    s.advance(secs(5)).await;
    let held = s.hold(CODEX, THREAD).await;

    s.advance(secs(60)).await;

    assert_eq!(continued(&s), NONE);
    assert!(s.logged_line(&format!(
        "codex: thread {THREAD} is held by a client now, so its continuation is dropped"
    )));
    drop(held);
}

#[tokio::test]
async fn once_the_hold_ends_a_new_limit_is_continued_as_before() {
    let mut s = Scenario::two(CODEX).await;
    debug_log(&mut s).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    let held = s.hold(CODEX, THREAD).await;
    s.world.hit_codex_limit(THREAD);
    s.watchers_report().await;
    s.advance(secs(30)).await;

    drop(held);
    s.advance(secs(60)).await;
    assert!(continued(&s).is_empty(), "ending a hold continues nothing by itself");

    s.world.hit_codex_limit(THREAD);
    s.watchers_report().await;
    s.advance(secs(10)).await;

    assert_eq!(continued(&s), [THREAD]);
    assert!(s.logged_line(&format!("codex: thread {THREAD} is held by a client")));
    assert!(s.logged_line(&format!("codex: thread {THREAD} is no longer held by a client")));
}

#[tokio::test]
async fn a_held_threads_own_usage_limit_report_still_gets_continue_with_a_restart() {
    let mut s = Scenario::two(CODEX).await;
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    let held = s.hold(CODEX, THREAD).await;
    // The host's process still had the old login, and the rollout watch saw its limit before the host's
    // report came.
    s.world.hit_codex_limit(THREAD);
    s.watchers_report().await;
    s.advance(secs(12)).await;

    let reported = s.report(host_usage_limit(THREAD)).await;

    assert!(reported.progress.is_empty(), "the verdict comes at once");
    assert!(
        matches!(
            &reported.verdict,
            Outcome::Continue { account: api::AccountId { name, .. }, restart: true, .. } if name == "work"
        ),
        "{reported:?}"
    );
    s.advance(secs(60)).await;
    assert!(continued(&s).is_empty(), "only the host continues the thread");
    drop(held);
}
