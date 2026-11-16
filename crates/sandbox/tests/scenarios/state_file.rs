//! A `state.json` from an older hotswap: the daemon reads it, keeps what it says, and saves it in this
//! build's format.
// Rewriting the file is a setup step, and one that fails should fail its test.
#![allow(clippy::unwrap_used)]

use hotswap_core::model::{App, Service, SignedOutReason};
use hotswap_core::service::CallError;
use hotswap_engine::ports::StoreFile;
use hotswap_protocol::accounts::{self as api, Usage};
use hotswap_sandbox::{Scenario, World, entry};
use jiff::SignedDuration;
use serde_json::Value;

use crate::refusal;

fn state_json(world: &World) -> Value {
    serde_json::from_slice(&world.file(StoreFile::State).unwrap()).unwrap()
}

/// Rewrites the world's `state.json` as version 1 wrote it, with signed-out reasons in words.
fn write_as_version_1(world: &World) {
    let mut state = state_json(world);
    state["version"] = Value::from(1);
    let logins = state["accounts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .flat_map(|account| account["logins"].as_object_mut().unwrap().values_mut());
    for login in logins {
        if let Some(reason) = login.pointer_mut("/signed_out/reason") {
            let words = match reason.as_str().unwrap() {
                "rejected" => "the service rejected it",
                "expired" => "login expired",
                "logged_out" => "logged out",
                other => panic!("unknown reason {other}"),
            };
            *reason = Value::from(words);
        }
    }
    world.write_file(StoreFile::State, &serde_json::to_vec(&state).unwrap());
}

fn reason(s: &Scenario, app: App, account: usize) -> Option<SignedOutReason> {
    let login = &s.engine().state().accounts[account].logins[&app];
    login.meta.signed_out.as_ref().map(|mark| mark.reason)
}

#[tokio::test]
async fn signed_out_marks_from_version_1_keep_their_reasons_and_messages() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.revoke(Service::Anthropic, "work");
    s.list(None).await;
    write_as_version_1(&s.world);

    let mut s = s.restart();

    assert_eq!(reason(&s, App::ClaudeCode, 0), Some(SignedOutReason::Rejected));
    assert_eq!(
        refusal(s.use_account(App::ClaudeCode, "work").await),
        "claude-code: work is signed out (the service rejected it). Run hotswap claude-code login and sign in as \
         work@example.com."
    );
    let state = state_json(&s.world);
    assert_eq!(state["version"], 2);
    assert_eq!(
        state["accounts"][0]["logins"]["claude-code"]["signed_out"]["reason"],
        "rejected"
    );
}

#[tokio::test]
async fn an_expired_mark_from_version_1_still_shows_as_an_expired_login() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world
        .set_renewal(Service::Anthropic, "work", Some(CallError::Status(401)));
    s.advance(SignedDuration::from_hours(9)).await;
    s.list(None).await;
    write_as_version_1(&s.world);

    let mut s = s.restart();

    assert_eq!(reason(&s, App::ClaudeCode, 0), Some(SignedOutReason::Expired));
    let accounts = s.list(Some(App::ClaudeCode)).await;
    let work = entry(&accounts, App::ClaudeCode, "work");
    let mark = work.signed_out.as_ref().unwrap();
    assert_eq!(mark.reason, api::SignedOutReason::Expired);
    assert_eq!(mark.message, "login expired");
    assert!(matches!(work.usage, Usage::Unknown { .. }));
}

#[tokio::test]
async fn a_codex_logout_from_version_1_keeps_its_reason() {
    let mut s = Scenario::two(App::Codex).await;
    s.world.log_out(App::Codex);
    s.login_file_changed(App::Codex).await;
    write_as_version_1(&s.world);

    let mut s = s.restart();

    assert_eq!(reason(&s, App::Codex, 1), Some(SignedOutReason::LoggedOut));
    assert_eq!(
        refusal(s.use_account(App::Codex, "personal").await),
        "codex: personal is signed out (logged out). Run hotswap codex login and sign in as personal@example.com."
    );
}
