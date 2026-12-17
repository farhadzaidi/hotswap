//! A host claims a single Codex turn. Losing a connection or a verdict must never send a second wake.

use hotswap_core::model::{App, Service};
use hotswap_protocol::error::ErrorCode;
use hotswap_protocol::event::Event;
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_protocol::session::DoneReason;
use hotswap_sandbox::{Hold, Reply, Scenario, Subscription, World};
use serde_json::json;

use crate::{continued_threads, secs};

const CODEX: App = App::Codex;
const OPENAI: Service = Service::OpenAi;
const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
const TURN: &str = "turn1";
const CLAIM: &str = "key1";
const NO_THREADS: [&str; 0] = [];
const NO_RESUMES: [(String, String); 0] = [];

fn recovery(action: &str) -> Request {
    claim_request(action, CLAIM)
}

fn claim_request(action: &str, claim: &str) -> Request {
    serde_json::from_value(json!({
        "type": "session.recovery",
        "app": "codex",
        "session": {"id": THREAD, "transcript_path": World::rollout_path(THREAD)},
        "turn_id": TURN,
        "claim": claim,
        "action": action,
    }))
    .unwrap_or_else(|error| panic!("invalid recovery request for {action}: {error}"))
}

fn start(s: &Scenario, turn: &str) {
    let line = json!({
        "timestamp": s.world.now().to_string(),
        "type": "event_msg",
        "payload": {"type": "task_started", "turn_id": turn},
    });
    s.world.append_rollout(THREAD, &line.to_string());
}

async fn tracked() -> (Scenario, Hold) {
    let mut s = Scenario::two(CODEX).await;
    let held = s.hold(CODEX, THREAD).await;
    start(&s, TURN);
    assert_eq!(
        s.request(recovery("track")).await,
        Ok(Outcome::Done {
            reason: DoneReason::NothingToDo
        })
    );
    s.world.set_used(OPENAI, "personal", 100.0, 20.0);
    (s, held)
}

async fn waiting() -> (Scenario, Hold) {
    let (mut s, held) = tracked().await;
    s.world.set_used(OPENAI, "work", 100.0, 20.0);
    s.world.hit_codex_limit(THREAD);
    assert_eq!(
        s.request(recovery("limit")).await,
        Ok(Outcome::Done {
            reason: DoneReason::NoAccountWithRoom
        })
    );
    s.watchers_report().await;
    (s, held)
}

fn granted_on_work(reply: &Reply) {
    assert!(
        matches!(reply, Ok(Outcome::Continue { account, restart: true, .. }) if account.name == "work"),
        "{reply:?}"
    );
}

fn no_grant(reply: &Reply) {
    assert_eq!(
        reply,
        &Ok(Outcome::Done {
            reason: DoneReason::RecoveryClosed
        })
    );
}

fn resumed(sub: &mut Subscription) -> Vec<(String, String)> {
    sub.events()
        .into_iter()
        .filter_map(|item| match item.event {
            Event::SessionResumed {
                session_id, account, ..
            } => Some((session_id, account.name)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_limit_seen_by_the_watcher_first_switches_once_and_only_confirmation_announces_the_resume() {
    let (mut s, _held) = tracked().await;
    let mut sub = s.subscribe(None, None).await;
    s.world.hit_codex_limit(THREAD);
    s.watchers_report().await;
    assert_eq!(s.world.active_handle(CODEX).as_deref(), Some("work"));

    granted_on_work(&s.request(recovery("limit")).await);
    no_grant(&s.request(recovery("limit")).await);
    assert_eq!(s.switches(CODEX), 1);
    assert!(!s.engine().state().continued_threads.contains_key(THREAD));
    assert_eq!(resumed(&mut sub), NO_RESUMES);

    start(&s, "continued");
    assert!(matches!(s.request(recovery("confirm")).await, Ok(Outcome::Done { .. })));
    no_grant(&s.request(recovery("confirm")).await);
    assert_eq!(resumed(&mut sub), [(THREAD.to_owned(), "work".to_owned())]);
    assert!(s.engine().state().continued_threads.contains_key(THREAD));
    assert_eq!(continued_threads(&s), NO_THREADS);
}

#[tokio::test]
async fn a_lost_verdict_stays_reserved_after_restart_even_when_another_account_becomes_available() {
    let (mut s, held) = tracked().await;
    s.world.hit_codex_limit(THREAD);
    granted_on_work(&s.request(recovery("limit")).await);
    s.release(held).await;
    s.watchers_report().await;
    let mut s = s.restart();
    s.world.set_used(OPENAI, "personal", 10.0, 20.0);
    s.use_account(CODEX, "personal").await.unwrap();
    s.advance(secs(20)).await;

    let _held = s.hold(CODEX, THREAD).await;
    no_grant(&s.request(recovery("limit")).await);
    no_grant(&s.request(recovery("retry")).await);
    assert!(!s.engine().state().continued_threads.contains_key(THREAD));
    assert_eq!(continued_threads(&s), NO_THREADS);
}

#[tokio::test]
async fn a_host_can_retry_once_when_an_account_becomes_available() {
    let (mut s, _held) = waiting().await;
    s.advance(secs(30)).await;
    s.world.set_used(OPENAI, "work", 10.0, 20.0);
    s.use_account(CODEX, "work").await.unwrap();

    granted_on_work(&s.request(recovery("retry")).await);
    no_grant(&s.request(recovery("retry")).await);
    s.advance(secs(20)).await;
    assert_eq!(continued_threads(&s), NO_THREADS);
}

#[tokio::test]
async fn cancelling_while_every_account_is_out_suppresses_late_reports_and_standalone_sends() {
    let (mut s, held) = waiting().await;
    assert!(matches!(s.request(recovery("cancel")).await, Ok(Outcome::Done { .. })));
    s.release(held).await;
    let mut s = s.restart();
    s.advance(secs(30)).await;
    s.world.set_used(OPENAI, "work", 10.0, 20.0);
    s.use_account(CODEX, "work").await.unwrap();
    s.advance(secs(20)).await;

    let _held = s.hold(CODEX, THREAD).await;
    no_grant(&s.request(recovery("limit")).await);
    no_grant(&s.request(recovery("retry")).await);
    assert_eq!(continued_threads(&s), NO_THREADS);
}

#[tokio::test]
async fn a_claim_survives_disconnection_and_restart_but_a_later_terminal_turn_can_continue() {
    let (mut s, held) = tracked().await;
    s.release(held).await;
    let mut s = s.restart();
    s.world.hit_codex_limit(THREAD);
    s.watchers_report().await;
    s.advance(secs(20)).await;
    assert_eq!(s.world.active_handle(CODEX).as_deref(), Some("work"));
    assert_eq!(continued_threads(&s), NO_THREADS);

    start(&s, "terminal");
    s.world.hit_codex_limit(THREAD);
    s.watchers_report().await;
    s.advance(secs(20)).await;
    assert_eq!(continued_threads(&s), [THREAD]);
}

#[tokio::test]
async fn a_reservation_that_cannot_be_saved_never_authorizes_or_announces_a_send() {
    let (mut s, _held) = waiting().await;
    s.advance(secs(30)).await;
    s.world.set_used(OPENAI, "work", 10.0, 20.0);
    s.use_account(CODEX, "work").await.unwrap();
    let mut sub = s.subscribe(None, None).await;
    s.world.fail_store_writes();

    let error = s.request(recovery("retry")).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal);
    assert_eq!(error.message, "couldn't save the state");
    assert!(!s.engine().state().continued_threads.contains_key(THREAD));
    assert_eq!(resumed(&mut sub), NO_RESUMES);
}

#[tokio::test]
async fn a_failed_confirmation_write_preserves_the_reservation_without_announcing_a_resume() {
    let (mut s, _held) = tracked().await;
    let mut sub = s.subscribe(None, None).await;
    s.world.hit_codex_limit(THREAD);
    granted_on_work(&s.request(recovery("limit")).await);
    start(&s, "continued");
    s.world.fail_store_writes();

    let error = s.request(recovery("confirm")).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal);
    assert!(!s.engine().state().continued_threads.contains_key(THREAD));
    assert_eq!(resumed(&mut sub), NO_RESUMES);
    let mut s = s.restart();
    no_grant(&s.request(recovery("retry")).await);
    assert!(!s.engine().state().continued_threads.contains_key(THREAD));
}

#[tokio::test]
async fn a_second_holder_cannot_confirm_or_reclaim_a_grant_to_the_first() {
    let (mut s, _held) = tracked().await;
    let _other = s.hold(CODEX, THREAD).await;
    let mut sub = s.subscribe(None, None).await;
    s.world.hit_codex_limit(THREAD);
    granted_on_work(&s.request(recovery("limit")).await);

    for action in ["confirm", "track", "limit", "retry"] {
        no_grant(&s.request(claim_request(action, "key2")).await);
    }
    assert_eq!(resumed(&mut sub), NO_RESUMES);
    assert!(!s.engine().state().continued_threads.contains_key(THREAD));
}

#[tokio::test]
async fn a_new_turn_in_the_rollout_invalidates_an_older_retry_when_room_returns() {
    let (mut s, _held) = waiting().await;
    s.advance(secs(30)).await;
    start(&s, "terminal");
    s.world.set_used(OPENAI, "work", 10.0, 20.0);
    s.use_account(CODEX, "work").await.unwrap();

    // No notification reached the daemon before the retry.
    no_grant(&s.request(recovery("retry")).await);
    no_grant(&s.request(recovery("limit")).await);
}

#[tokio::test]
async fn a_delayed_registration_without_a_rollout_cannot_reopen_a_grant() {
    let (mut s, _held) = tracked().await;
    s.world.hit_codex_limit(THREAD);
    granted_on_work(&s.request(recovery("limit")).await);

    // The first turn's delayed registration arrives just before the host reconnects.
    let mut delayed = claim_request("track", "earlier");
    if let Request::SessionRecovery { session, turn_id, .. } = &mut delayed {
        *turn_id = "older".to_owned();
        session.transcript_path = None;
    }
    no_grant(&s.request(delayed).await);
    no_grant(&s.request(recovery("track")).await);
    no_grant(&s.request(recovery("limit")).await);
}

#[tokio::test]
async fn large_tool_output_still_allows_the_host_to_resume_exactly_once() {
    let (mut s, held) = tracked().await;
    let mut sub = s.subscribe(None, None).await;
    let result = json!({
        "timestamp": s.world.now().to_string(),
        "type": "response_item",
        "payload": {"type": "function_call_output", "output": "x".repeat(300_000)},
    });
    s.world.append_rollout(THREAD, &result.to_string());
    s.world.hit_codex_limit(THREAD);
    granted_on_work(&s.request(recovery("limit")).await);
    no_grant(&s.request(recovery("limit")).await);

    // The watcher sees the marker only after the host has disconnected.
    s.release(held).await;
    s.watchers_report().await;
    s.advance(secs(30)).await;
    assert_eq!(s.world.active_handle(CODEX).as_deref(), Some("work"));
    assert_eq!(continued_threads(&s), NO_THREADS);
    assert_eq!(resumed(&mut sub), NO_RESUMES);
    assert!(!s.engine().state().continued_threads.contains_key(THREAD));
}

#[tokio::test]
async fn a_new_start_with_no_turn_id_prevents_recovery_by_either_writer() {
    let (mut s, held) = tracked().await;
    start(&s, "");
    s.world.hit_codex_limit(THREAD);
    no_grant(&s.request(recovery("limit")).await);
    s.release(held).await;
    s.watchers_report().await;
    s.advance(secs(30)).await;
    assert_eq!(s.world.active_handle(CODEX).as_deref(), Some("work"));
    assert_eq!(continued_threads(&s), NO_THREADS);
}

#[tokio::test]
async fn a_cancelled_marker_cannot_outlive_its_claim() {
    let (mut s, held) = tracked().await;
    s.advance(secs(3 * 3600)).await;
    s.world.hit_codex_limit(THREAD);
    s.watchers_report().await;
    assert_eq!(
        s.request(recovery("cancel")).await,
        Ok(Outcome::Done {
            reason: DoneReason::NothingToDo
        })
    );
    s.release(held).await;
    s.advance(secs(22 * 3600)).await;
    let mut s = s.restart();
    s.world.set_used(OPENAI, "personal", 10.0, 20.0);
    s.use_account(CODEX, "personal").await.unwrap();
    s.advance(secs(20)).await;
    assert_eq!(continued_threads(&s), NO_THREADS);
}

#[tokio::test]
async fn an_older_rollout_with_the_same_thread_id_cannot_reopen_a_grant() {
    let (mut s, held) = tracked().await;
    s.world.hit_codex_limit(THREAD);
    granted_on_work(&s.request(recovery("limit")).await);
    let other = World::rollout_named(&format!("rollout-2026-11-07T12-00-00-{THREAD}_old.jsonl"));
    s.world.append_to_rollout(
        &other,
        &json!({
            "timestamp": s.world.now().to_string(),
            "type": "event_msg", "payload": {"type":"task_started", "turn_id": "older"}
        })
        .to_string(),
    );
    let mut delayed = claim_request("track", "earlier");
    if let Request::SessionRecovery { session, turn_id, .. } = &mut delayed {
        *turn_id = "older".to_owned();
        session.transcript_path = Some(other.display().to_string());
    }
    no_grant(&s.request(delayed).await);
    no_grant(&s.request(recovery("track")).await);
    no_grant(&s.request(recovery("limit")).await);
    s.release(held).await;
    s.advance(secs(30)).await;
    assert_eq!(continued_threads(&s), NO_THREADS);
}
