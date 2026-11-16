//! The Claude desktop app with the real binary and its real file adapters, in a throwaway machine. Its
//! safe storage is the macOS format, so these run on macOS.
#![cfg(target_os = "macos")]

mod support;

use std::fs;

use serde_json::json;
use support::{Account, Machine, read_json, write_json};

const WORK: Account = Account("work");
const PERSONAL: Account = Account("personal");
const STRANGER: Account = Account("stranger");

#[test]
fn a_switch_restores_the_saved_entries_byte_for_byte_with_their_cookies_and_drops_the_journal() {
    let machine = Machine::new();
    machine.install_desktop_app();
    let homes = machine.app_homes();
    let config = homes.claude_desktop_data().join("config.json");
    write_json(&config, &json!({"locale": "en"}));
    let work = machine.claude_desktop_signs_in(WORK);
    assert!(machine.run("list").succeeded());
    let personal = machine.claude_desktop_signs_in(PERSONAL);
    assert!(machine.run("list").succeeded());
    let journal = homes.claude_desktop_data().join("Cookies-journal");
    fs::write(&journal, b"left by the app").unwrap();

    let run = machine.run("claude-desktop use work");

    assert!(run.succeeded(), "{run:?}");
    assert!(
        run.stdout
            .starts_with("claude-desktop: switched to work (work@example.com)"),
        "{run:?}"
    );
    assert_eq!(homes.claude_desktop_entries(), work);
    assert_eq!(homes.claude_desktop_chat().as_deref(), Some("work"));
    assert!(!journal.exists());
    assert_eq!(read_json(&config)["locale"], "en");

    assert!(machine.run("claude-desktop use personal").succeeded());
    assert_eq!(homes.claude_desktop_entries(), personal);
    assert_eq!(homes.claude_desktop_chat().as_deref(), Some("personal"));
}

#[test]
fn login_saves_the_current_login_then_clears_its_tokens_and_claude_ai_cookies() {
    let machine = Machine::new();
    machine.install_desktop_app();
    let homes = machine.app_homes();
    let work = machine.claude_desktop_signs_in(WORK);

    let run = machine.run("claude-desktop login");

    assert!(run.succeeded(), "{run:?}");
    assert!(run.stdout.contains("sign in to the next account in the app"), "{run:?}");
    assert!(homes.claude_desktop_entries().is_empty());
    assert_eq!(homes.claude_desktop_chat(), None);
    assert!(machine.run("claude-desktop use work").succeeded());
    assert_eq!(homes.claude_desktop_entries(), work);
}

#[test]
fn login_refuses_and_changes_nothing_when_it_cannot_save_the_current_login() {
    let machine = Machine::new();
    machine.install_desktop_app();
    let homes = machine.app_homes();
    // An account the service doesn't know, so its login can't be confirmed and saved.
    let stranger = homes.claude_desktop_signs_in(STRANGER.0).unwrap();

    let run = machine.run("claude-desktop login");

    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(
        run.stderr
            .contains("claude-desktop: hotswap couldn't save the current login, so it changed nothing."),
        "{run:?}"
    );
    assert_eq!(homes.claude_desktop_entries(), stranger);
    assert_eq!(homes.claude_desktop_chat().as_deref(), Some("stranger"));
}

#[test]
fn list_and_doctor_note_that_chat_is_signed_out_while_the_app_is_closed() {
    let machine = Machine::new();
    machine.install_desktop_app();
    machine.claude_desktop_signs_in(WORK);
    assert!(!machine.run("list").stdout.contains("chat is signed out"));

    machine.app_homes().claude_desktop_chat_signs_out().unwrap();

    let list = machine.run("list");
    assert!(list.stdout.contains("! desktop: chat is signed out"), "{list:?}");
    let doctor = machine.run("doctor");
    assert!(doctor.stdout.contains("! chat is signed out"), "{doctor:?}");
}
