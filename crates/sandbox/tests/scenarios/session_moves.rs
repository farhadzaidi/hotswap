//! Claude Code's session-account check: every move between two saved `claude-code` accounts stays approved
//! in `~/.claude.json`.

use hotswap_core::model::{App, Service};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_sandbox::{Scenario, by_name};
use jiff::SignedDuration;
use serde_json::{Value, json};

const CODE: App = App::ClaudeCode;
const ANTHROPIC: Service = Service::Anthropic;

/// Claude Code's name for a move from the account `from` to `to`, as the fake service keys them.
fn approval(from: &str, to: &str) -> String {
    format!("login:uuid-{from}:org-{from}>login:uuid-{to}:org-{to}")
}

/// The moves `~/.claude.json` approves, sorted.
fn approved(s: &Scenario) -> Vec<String> {
    let config = s.world.claude_config().unwrap_or(Value::Null);
    let mut moves: Vec<String> = config["approvedAccountMoves"]
        .as_object()
        .map(|moves| {
            moves
                .iter()
                .filter(|(_, approved)| **approved == json!(true))
                .map(|(name, _)| name.clone())
                .collect()
        })
        .unwrap_or_default();
    moves.sort();
    moves
}

/// Every move between the accounts, sorted.
fn all_moves(handles: &[&str]) -> Vec<String> {
    let mut moves: Vec<String> = handles
        .iter()
        .flat_map(|from| {
            handles
                .iter()
                .filter(move |to| *to != from)
                .map(move |to| approval(from, to))
        })
        .collect();
    moves.sort();
    moves
}

fn remove(account: &str) -> Request {
    Request::AccountsRemove {
        app: CODE.into(),
        account: by_name(account),
        environment: None,
    }
}

const FAILED_SYNC: &str = "claude-code: couldn't approve session moves between saved accounts in ~/.claude.json";

#[tokio::test]
async fn saved_accounts_are_approved_and_named_as_they_are_saved() {
    let s = Scenario::two(CODE).await;

    assert_eq!(approved(&s), all_moves(&["work", "personal"]));
    let config = s.world.claude_config().unwrap();
    assert_eq!(
        config["knownAccounts"]["uuid-work"],
        json!({"emailAddress": "work@example.com", "organizations": {"org-work": "Org work"}})
    );
}

#[tokio::test]
async fn a_switch_approves_the_moves_again_after_claude_code_wrote_over_them() {
    let mut s = Scenario::two(CODE).await;
    // A running session saves its own copy of the file, without the approvals.
    s.world.set_claude_config(Some(json!({"numStartups": 7})));

    s.use_account(CODE, "work").await.unwrap();

    assert_eq!(approved(&s), all_moves(&["work", "personal"]));
    assert_eq!(s.world.claude_config().unwrap()["numStartups"], json!(7));
}

#[tokio::test]
async fn a_new_account_is_approved_with_every_saved_one() {
    let mut s = Scenario::two(CODE).await;

    s.world.add_account(ANTHROPIC, "syed3");
    s.sign_in(CODE, "syed3").await;

    assert_eq!(approved(&s), all_moves(&["work", "personal", "syed3"]));
}

#[tokio::test]
async fn a_rename_fills_in_what_the_file_lacks() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_claude_config(Some(json!({})));

    let reply = s
        .request(Request::AccountsRename {
            app: CODE.into(),
            account: by_name("work"),
            new_name: String::from("job"),
            environment: None,
        })
        .await;

    assert!(matches!(reply, Ok(Outcome::Renamed { .. })), "{reply:?}");
    assert_eq!(approved(&s), all_moves(&["work", "personal"]));
}

#[tokio::test]
async fn a_removed_account_loses_its_moves_with_the_accounts_still_saved() {
    let mut s = Scenario::with_accounts(CODE, &["work", "side", "personal"]).await;
    let mut config = s.world.claude_config().unwrap();
    config["approvedAccountMoves"]["login:a:b>login:c:d"] = json!(true);
    s.world.set_claude_config(Some(config));

    s.request(remove("side")).await.unwrap();

    let mut expected = all_moves(&["work", "personal"]);
    expected.push(String::from("login:a:b>login:c:d"));
    expected.sort();
    assert_eq!(approved(&s), expected);
    // What Claude Code knows of the account stays, as Claude Code's own record.
    assert!(
        s.world.claude_config().unwrap()["knownAccounts"]
            .get("uuid-side")
            .is_some()
    );
}

#[tokio::test]
async fn a_removal_whose_sync_failed_is_finished_by_the_next_sync_even_after_a_restart() {
    let mut s = Scenario::with_accounts(CODE, &["work", "side", "personal"]).await;
    s.world.lock_claude_config(true);

    s.request(remove("side")).await.unwrap();

    assert!(s.logged_text(FAILED_SYNC));
    assert_eq!(approved(&s), all_moves(&["work", "side", "personal"]));

    s.world.lock_claude_config(false);
    let mut s = s.restart();
    s.advance(SignedDuration::ZERO).await;

    assert_eq!(approved(&s), all_moves(&["work", "personal"]));
}

#[tokio::test]
async fn the_daemon_approves_the_moves_when_it_starts() {
    let s = Scenario::two(CODE).await;
    s.world.set_claude_config(Some(json!({})));

    let mut s = s.restart();
    s.advance(SignedDuration::ZERO).await;

    assert_eq!(approved(&s), all_moves(&["work", "personal"]));
}

#[tokio::test]
async fn a_sync_that_fails_is_logged_and_never_fails_the_switch() {
    let mut s = Scenario::two(CODE).await;
    s.world.lock_claude_config(true);

    let reply = s.use_account(CODE, "work").await;

    assert!(matches!(reply, Ok(Outcome::Switched { .. })), "{reply:?}");
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    assert!(s.logged_line(&format!(
        "{FAILED_SYNC} (couldn't take Claude Code's lock on it within 5 seconds); hotswap tries again at the next \
         switch"
    )));
}

#[tokio::test]
async fn a_missing_claude_json_is_left_missing() {
    let mut s = Scenario::two(CODE).await;
    s.world.set_claude_config(None);

    s.use_account(CODE, "work").await.unwrap();

    assert_eq!(s.world.claude_config(), None);
    assert!(!s.logged_text(FAILED_SYNC));
}

#[tokio::test]
async fn codex_switches_leave_claude_code_s_file_alone() {
    let mut s = Scenario::two(App::Codex).await;
    s.world.set_claude_config(Some(json!({})));

    s.use_account(App::Codex, "work").await.unwrap();

    assert_eq!(s.world.claude_config(), Some(json!({})));
}
