//! The early switch at a Claude Code turn end.

use hotswap_core::model::{App, Service};
use hotswap_engine::ports::StoreFile;
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::EarlySwitch;
use hotswap_sandbox::{Scenario, Verdict, stop, stop_failure};

use crate::mins;

const CODE: App = App::ClaudeCode;
const ANTHROPIC: Service = Service::Anthropic;

fn active(s: &Scenario) -> Option<String> {
    s.world.active_handle(CODE)
}

#[tokio::test]
async fn below_the_early_percentage_a_turn_end_reads_only_the_active_account() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 85.0, 20.0);

    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);

    assert_eq!(s.world.usage_calls(ANTHROPIC, "personal"), 1);
    assert_eq!(s.world.usage_calls(ANTHROPIC, "work"), 0);
    assert_eq!(active(&s).as_deref(), Some("personal"));
}

#[tokio::test]
async fn at_the_early_percentage_it_switches_to_the_account_with_the_most_room_without_a_wake() {
    let mut s = Scenario::with_accounts(CODE, &["work", "home", "personal"]).await;
    s.world.set_used(ANTHROPIC, "personal", 20.0, 92.0);
    s.world.set_used(ANTHROPIC, "work", 40.0, 0.0);
    s.world.set_used(ANTHROPIC, "home", 20.0, 0.0);

    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);

    assert_eq!(active(&s).as_deref(), Some("home"));
    assert!(s.logged_line("claude-code: early switch, the active account is near its limit: personal -> home"));
}

#[tokio::test]
async fn an_early_check_reuses_other_accounts_usage_and_reads_only_its_own_app() {
    let mut s = Scenario::two(CODE).await;
    s.world.add_account(Service::OpenAi, "codex-user");
    s.sign_in(App::Codex, "codex-user").await;
    s.advance(mins(1)).await;
    s.world.set_used(ANTHROPIC, "personal", 92.0, 20.0);
    s.world.set_used(ANTHROPIC, "work", 20.0, 20.0);
    s.list(Some(CODE)).await;
    s.world.set_used(ANTHROPIC, "work", 95.0, 95.0);
    s.world.forget_usage_calls(ANTHROPIC);
    s.world.forget_usage_calls(Service::OpenAi);

    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert_eq!(s.world.usage_calls(ANTHROPIC, "work"), 0);
    assert_eq!(s.world.usage_calls(Service::OpenAi, "codex-user"), 0);
}

#[tokio::test]
async fn the_check_runs_at_most_every_five_minutes_across_sessions() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 50.0, 20.0);
    s.hook(stop("s1")).await;
    s.advance(mins(1)).await;
    s.hook(stop("s2")).await;
    assert_eq!(s.world.usage_calls(ANTHROPIC, "personal"), 1);

    s.advance(mins(4)).await;
    s.hook(stop("s1")).await;

    assert_eq!(s.world.usage_calls(ANTHROPIC, "personal"), 2);
}

#[tokio::test]
async fn the_debug_overrides_change_the_percentage_and_the_spacing() {
    let s = Scenario::two(CODE).await;
    s.world.write_file(
        StoreFile::Settings,
        br#"{"debug": {"early_switch": 70, "early_check_minutes": 1}}"#,
    );
    let mut s = s.restart();
    s.world.set_used(ANTHROPIC, "personal", 75.0, 0.0);

    s.hook(stop("s1")).await;
    assert_eq!(active(&s).as_deref(), Some("work"));

    s.world.set_used(ANTHROPIC, "work", 75.0, 0.0);
    s.world.set_used(ANTHROPIC, "personal", 10.0, 0.0);
    s.advance(mins(1)).await;
    s.hook(stop("s1")).await;
    assert_eq!(active(&s).as_deref(), Some("personal"));
}

#[tokio::test]
async fn with_the_early_switch_off_no_check_runs() {
    let mut s = Scenario::two(CODE).await;
    s.request(Request::SettingsSetDebug {
        log: None,
        early_switch: Some(EarlySwitch::Off),
    })
    .await
    .unwrap();
    s.world.set_used(ANTHROPIC, "personal", 95.0, 0.0);

    s.hook(stop("s1")).await;

    assert_eq!(s.world.usage_calls(ANTHROPIC, "personal"), 0);
    assert_eq!(active(&s).as_deref(), Some("personal"));
}

#[tokio::test]
async fn it_stays_when_no_other_account_is_below_the_percentage() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 95.0, 0.0);
    s.world.set_used(ANTHROPIC, "work", 92.0, 0.0);

    s.hook(stop("s1")).await;

    assert_eq!(active(&s).as_deref(), Some("personal"));
    assert!(s.logged_line("claude-code: early check: personal is at 5h 95%, 7d 0%, and no other account is better"));
}

#[tokio::test]
async fn an_out_active_account_switches_as_at_a_limit_even_to_one_above_the_percentage() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 0.0);
    s.world.set_used(ANTHROPIC, "work", 95.0, 0.0);

    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert!(s.logged_line("claude-code: early switch, the active account is out: personal -> work"));
}

#[tokio::test]
async fn a_note_handled_earlier_does_not_stop_the_check() {
    let mut s = Scenario::two(CODE).await;
    s.world.append_transcript(
        "s1",
        r#"{"type":"user","isMeta":true,"uuid":"n1","message":{"role":"user","content":"[Usage limit reached.]"}}"#,
    );
    s.world.set_used(ANTHROPIC, "personal", 92.0, 0.0);
    s.hook(stop_failure("s1")).await;
    s.advance(mins(1)).await;

    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);

    assert_eq!(active(&s).as_deref(), Some("work"));
}
