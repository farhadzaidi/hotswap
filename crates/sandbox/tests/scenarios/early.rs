//! The early switch at a Claude Code turn end, and on any fresh reading of the active account.

use hotswap_core::model::{App, Service};
use hotswap_engine::ports::StoreFile;
use hotswap_protocol::accounts::{self as api, Accounts, ActiveAccount};
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::{AutoSwapSetting, EarlySwitch};
use hotswap_sandbox::{Scenario, Verdict, World, stop, stop_failure};
use jiff::SignedDuration;

use crate::{mins, out_until, secs};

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

/// The account a list showed Claude Code on.
fn listed_active(accounts: &Accounts) -> Option<&str> {
    let entry = accounts.apps.iter().find(|entry| entry.app == api::App::from(CODE))?;
    match &entry.active {
        ActiveAccount::Saved(account) => Some(&account.name),
        _ => None,
    }
}

fn list_request() -> Request {
    Request::AccountsList {
        apps: Some(vec![CODE.into()]),
        refresh: true,
        environment: None,
    }
}

#[tokio::test]
async fn a_list_that_reads_the_active_account_out_switches_as_an_early_switch_does() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);
    let left = s.world.saved_login(CODE, "personal").unwrap();

    let accounts = s.list(Some(CODE)).await;

    assert_eq!(
        listed_active(&accounts),
        Some("personal"),
        "the list shows what it read"
    );
    assert_eq!(active(&s).as_deref(), Some("work"));
    assert!(s.logged_line("claude-code: early switch, the active account is out: personal -> work"));
    assert_eq!(s.world.usage_calls(ANTHROPIC, "personal"), 1);
    assert_eq!(s.world.usage_calls(ANTHROPIC, "work"), 1);
    let renewed = s.world.saved_login(CODE, "personal").unwrap();
    assert!(
        !World::same_tokens(CODE, &left, &renewed),
        "the login it left is renewed"
    );
}

#[tokio::test]
async fn a_list_that_reads_the_active_account_at_the_early_percentage_switches() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 20.0, 92.0);

    s.list(Some(CODE)).await;

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert!(s.logged_line("claude-code: early switch, the active account is near its limit: personal -> work"));
}

#[tokio::test]
async fn a_list_that_reads_the_active_account_below_the_early_percentage_switches_nothing() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 85.0, 20.0);

    s.list(Some(CODE)).await;

    assert_eq!(active(&s).as_deref(), Some("personal"));
    assert_eq!(s.switches(CODE), 0);
}

#[tokio::test]
async fn with_auto_swap_off_a_list_that_reads_the_active_account_out_switches_nothing() {
    let mut s = Scenario::two(CODE).await;
    let set = s
        .request(Request::SettingsSetAutoSwap {
            app: None,
            value: AutoSwapSetting::Off,
        })
        .await;
    assert!(set.is_ok(), "{set:?}");
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);

    s.list(Some(CODE)).await;

    assert_eq!(active(&s).as_deref(), Some("personal"));
    assert_eq!(s.switches(CODE), 0);
}

#[tokio::test]
async fn a_list_that_reads_every_account_out_switches_nothing() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "personal", mins(90));
    out_until(&s, ANTHROPIC, "work", mins(30));

    s.list(Some(CODE)).await;

    assert_eq!(active(&s).as_deref(), Some("personal"));
    assert_eq!(s.switches(CODE), 0);
    assert!(
        !s.logged_text("no other account is better"),
        "a list's check logs only in detail"
    );
}

#[tokio::test]
async fn two_fresh_readings_in_quick_succession_switch_once() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 100.0, 20.0);

    // Two lists, each reading fresh, both answered before the check runs.
    s.start_request(list_request()).await;
    s.world.set_now(s.world.now() + secs(21));
    s.start_request(list_request()).await;
    assert_eq!(s.world.usage_calls(ANTHROPIC, "personal"), 2);
    s.advance(SignedDuration::ZERO).await;

    assert_eq!(active(&s).as_deref(), Some("work"));
    assert_eq!(s.switches(CODE), 1);
    s.advance(secs(30)).await;
    s.list(Some(CODE)).await;
    assert_eq!(s.switches(CODE), 1, "the account switched to has room");
}

#[tokio::test]
async fn a_turn_end_right_after_a_lists_check_reads_nothing_more() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_used(ANTHROPIC, "personal", 50.0, 20.0);
    s.list(Some(CODE)).await;
    s.advance(secs(30)).await;

    assert_eq!(s.hook(stop("s1")).await, Verdict::Done);

    assert_eq!(
        s.world.usage_calls(ANTHROPIC, "personal"),
        1,
        "the list's check counts for the spacing"
    );
}
