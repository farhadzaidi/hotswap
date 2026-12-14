//! What a held wake reads in its session's transcript: Claude Code noticing the switch sends the wake early,
//! and a turn the session ran on its own since its hook drops it.

use hotswap_core::model::{App, Service};
use hotswap_core::output::messages;
use hotswap_core::session::hook::{HeadlessStop, SESSION_ID_VAR};
use hotswap_protocol::request::Request;
use hotswap_sandbox::{Scenario, Verdict, World, headless, name, stop, stop_failure};
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::{limit_note, mins, out_until, secs, wake};

const CODE: App = App::ClaudeCode;
const ANTHROPIC: Service = Service::Anthropic;

/// What Claude Code 2.1.326 and later records at `at` when a change of login stops its own continue.
fn login_changed(at: Timestamp) -> String {
    format!(
        r#"{{"type":"system","subtype":"informational","level":"warning","content":"Automatic continue stopped · your login changed or ended · send a prompt to continue","timestamp":"{at}"}}"#
    )
}

const PROMPT: &str = r#"{"type":"user","uuid":"p1","message":{"role":"user","content":"keep going"}}"#;
const REPLY: &str = r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"text","text":"Continuing."}]}}"#;
const TURN_DURATION: &str = r#"{"type":"system","subtype":"turn_duration","isMeta":false}"#;
const API_ERROR: &str = r#"{"type":"assistant","uuid":"e1","isApiErrorMessage":true,"error":"overloaded","message":{"role":"assistant","content":[{"type":"text","text":"Overloaded"}]}}"#;

/// `work` and `personal` saved for Claude Code, `personal` active and out, so a limit switches to `work`.
/// Debug logging is on, for the lines about dropped wakes.
async fn personal_out() -> Scenario {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    let set = s
        .request(Request::SettingsSetDebug {
            log: Some(true),
            early_switch: None,
        })
        .await;
    assert!(set.is_ok(), "{set:?}");
    s
}

/// The session writes `line` to its transcript, and the engine hears of it as the watch reports it.
async fn record(s: &mut Scenario, session: &str, line: &str) {
    s.world.append_transcript(session, line);
    s.watchers_report().await;
}

#[tokio::test]
async fn a_wake_goes_out_once_claude_code_notes_the_change_of_login_before_the_settle_time() {
    let mut s = personal_out().await;
    let failed_at = s.world.now();
    let mut hook = s.start_hook(stop_failure("s1")).await;
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    s.advance(secs(9)).await;
    record(&mut s, "s1", TURN_DURATION).await;
    assert_eq!(hook.verdict(), None, "a write without the notice changes nothing");
    s.advance(secs(1)).await;

    let at = s.world.now();
    record(&mut s, "s1", &login_changed(at)).await;

    assert_eq!(hook.verdict(), Some(wake("work")));
    assert_eq!(s.world.now(), failed_at + secs(10));
    assert!(s.logged_line("debug claude-code: session s1 noticed the switch, so its wake goes out now"));
}

#[tokio::test]
async fn the_transcripts_of_held_wakes_are_watched_only_while_they_are_held() {
    let mut s = personal_out().await;
    assert!(s.world.watched_transcripts().is_empty());
    let mut hook = s.start_hook(stop_failure("s1")).await;

    assert_eq!(s.world.watched_transcripts(), [World::transcript_path("s1")].into());
    s.advance(secs(65)).await;

    assert_eq!(hook.verdict(), Some(wake("work")));
    assert!(s.world.watched_transcripts().is_empty());
}

#[tokio::test]
async fn a_transcript_watch_that_failed_is_tried_again_at_the_next_step() {
    let mut s = personal_out().await;
    s.world.fail_next_transcript_watch();
    let mut hook = s.start_hook(stop_failure("s1")).await;
    assert!(s.world.watched_transcripts().is_empty());
    assert!(s.logged_text("claude-code: couldn't watch the transcripts of held wakes: no watches left"));

    s.list(None).await;

    assert_eq!(s.world.watched_transcripts(), [World::transcript_path("s1")].into());
    s.advance(secs(10)).await;
    let at = s.world.now();
    record(&mut s, "s1", &login_changed(at)).await;
    assert_eq!(hook.verdict(), Some(wake("work")));
}

#[tokio::test]
async fn a_partly_installed_transcript_watch_is_removed_when_both_wakes_end() {
    let mut s = personal_out().await;
    out_until(&s, ANTHROPIC, "personal", mins(180));
    out_until(&s, ANTHROPIC, "work", mins(60));
    let mut first = s.start_hook(stop_failure("s1")).await;
    let mut second = s.start_hook(stop_failure("s2")).await;
    assert!(s.world.watched_transcripts().is_empty());

    s.world.fail_next_transcript_watch();
    s.advance(mins(61)).await;
    assert_eq!(
        s.world.watched_transcripts(),
        [World::transcript_path("s1")].into(),
        "{:?}",
        s.world.log_lines()
    );
    assert!(s.logged_text("couldn't watch the transcripts of held wakes: no watches left"));

    s.advance(secs(65)).await;

    assert_eq!(first.verdict(), Some(wake("work")));
    assert_eq!(second.verdict(), Some(wake("work")));
    assert!(s.world.watched_transcripts().is_empty());
}

#[tokio::test]
async fn a_notice_written_before_the_hook_does_not_wake_early() {
    let mut s = Scenario::two(CODE).await;
    s.use_account(CODE, "work").await.unwrap();
    let switched_at = s.world.now();
    s.advance(secs(1)).await;
    let mut first = s.start_hook(stop_failure("s1")).await;
    s.advance(secs(9)).await;
    let noted = s.world.now();
    record(&mut s, "s1", &login_changed(noted)).await;
    assert_eq!(first.verdict(), Some(wake("work")));
    s.advance(secs(2)).await;

    // The early wake failed again at once; the notice before this hook is about the last switch, which the
    // session may not be past.
    let mut second = s.start_hook(stop_failure("s1")).await;
    record(&mut s, "s1", TURN_DURATION).await;
    assert_eq!(second.verdict(), None);
    s.advance((switched_at + secs(65)).duration_since(s.world.now())).await;

    assert_eq!(
        second.verdict(),
        Some(wake("work")),
        "the settle time outlasts the 30 seconds between wakes"
    );
}

#[tokio::test]
async fn a_wake_is_dropped_when_the_session_ran_a_turn_since_its_failure() {
    let mut s = personal_out().await;
    let mut hook = s.start_hook(stop_failure("s1")).await;
    s.advance(secs(20)).await;
    // You sent a prompt before the settle time was up, and the model replied.
    record(&mut s, "s1", PROMPT).await;
    record(&mut s, "s1", REPLY).await;
    s.advance(secs(45)).await;

    assert_eq!(hook.verdict(), Some(Verdict::Done));
    assert!(s.logged_line("debug claude-code: dropped the wake for session s1: it ran a turn since the limit"));
}

#[tokio::test]
async fn a_turn_that_replied_and_then_failed_with_an_api_error_keeps_its_wake() {
    let mut s = personal_out().await;
    let mut hook = s.start_hook(stop_failure("s1")).await;
    s.advance(secs(20)).await;
    record(&mut s, "s1", PROMPT).await;
    record(&mut s, "s1", REPLY).await;
    record(&mut s, "s1", API_ERROR).await;
    s.advance(secs(45)).await;

    assert_eq!(hook.verdict(), Some(wake("work")));
}

#[tokio::test]
async fn a_turn_ends_own_late_replies_keep_the_wake_after_a_usage_limit_note() {
    let mut s = personal_out().await;
    s.world.append_transcript("s1", &limit_note("n1"));
    let mut hook = s.start_hook(stop("s1")).await;
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    // Claude Code wrote the wrapped-up turn's reply after the Stop hook started, then its own system lines.
    record(
        &mut s,
        "s1",
        r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"…"}]}}"#,
    )
    .await;
    record(&mut s, "s1", REPLY).await;
    record(&mut s, "s1", r#"{"type":"system","subtype":"stop_hook_summary"}"#).await;
    s.advance(secs(65)).await;

    assert_eq!(hook.verdict(), Some(wake("work")));
}

#[tokio::test]
async fn after_a_usage_limit_note_a_prompt_and_its_reply_drop_the_wake() {
    let mut s = personal_out().await;
    s.world.append_transcript("s1", &limit_note("n1"));
    let mut hook = s.start_hook(stop("s1")).await;
    s.advance(secs(30)).await;
    record(&mut s, "s1", PROMPT).await;
    record(&mut s, "s1", REPLY).await;
    s.advance(secs(35)).await;

    assert_eq!(hook.verdict(), Some(Verdict::Done));
}

#[tokio::test]
async fn a_wake_about_a_headless_session_goes_out_though_the_starter_ran_a_turn() {
    let mut s = personal_out().await;
    s.world
        .add_process(900, [(SESSION_ID_VAR.to_owned(), String::from("parent"))]);
    let stopped_at = s.world.now();
    s.hook(headless(stop_failure("child"), 900)).await;
    s.advance(secs(5)).await;
    let mut parent = s.start_hook(stop("parent")).await;
    record(&mut s, "parent", PROMPT).await;
    record(&mut s, "parent", REPLY).await;
    s.advance(secs(60)).await;

    let stopped = HeadlessStop {
        session_id: "child".into(),
        cwd: Some(String::from("/src/child")),
        at: stopped_at,
    };
    let expected = messages::headless(&[stopped], &name("work"), s.world.now(), &TimeZone::UTC).unwrap();
    assert_eq!(parent.verdict(), Some(Verdict::Wake(expected)));
}
