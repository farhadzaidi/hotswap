//! A new login that is out already: a sign-in, or a login the watch notices, whose account has no room. Its
//! usage is read at once, and auto-swap moves off it before the app's next turn fails at its limit.

use std::path::PathBuf;

use hotswap_core::model::{App, Service};
use hotswap_protocol::accounts::AccountId;
use hotswap_protocol::event::{Event, SwitchTrigger};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::AutoSwapSetting;
use hotswap_protocol::sign_in::{AfterSignedInOut, SignInStep, SignedInOut};
use hotswap_sandbox::{Action, Reply, Scenario, key};
use jiff::SignedDuration;

use crate::{mins, out_until};

const CODE: App = App::ClaudeCode;
const CODEX: App = App::Codex;
const ANTHROPIC: Service = Service::Anthropic;
const OPENAI: Service = Service::OpenAi;

fn id(service: Service, handle: &str) -> AccountId {
    AccountId {
        key: key(service, handle).to_string(),
        name: handle.to_owned(),
    }
}

/// Starts a sign-in and returns its ID, and the folder a Codex sign-in leaves its login in.
async fn begin(s: &mut Scenario, app: App) -> (String, Option<PathBuf>) {
    match s.start_sign_in(app).await {
        Ok(Outcome::SignInStarted { sign_in, step, .. }) => {
            let home = match step {
                SignInStep::Run(command) => command.add_env.get("CODEX_HOME").map(PathBuf::from),
                _ => None,
            };
            (sign_in, home)
        }
        other => panic!("expected a sign-in, got {other:?}"),
    }
}

/// Signs in to the account through hotswap, as `hotswap <app> login` does, and returns the result.
async fn log_in(s: &mut Scenario, app: App, handle: &str) -> Reply {
    let (sign_in, home) = begin(s, app).await;
    match home {
        Some(home) => s.world.codex_signs_in_at(&home, handle),
        None => s.world.sign_in(app, handle),
    }
    s.finish_sign_in(&sign_in).await
}

/// The saved account's name and whether the app uses it, and what the result said about it being out.
fn signed_in(reply: Reply) -> (String, bool, Option<SignedInOut>) {
    match reply {
        Ok(Outcome::SignedIn { account, out, .. }) => (account.name, account.in_use, out),
        other => panic!("expected a saved account, got {other:?}"),
    }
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

#[tokio::test]
async fn signing_in_to_an_out_account_switches_away_and_says_so() {
    let mut s = Scenario::two(CODE).await;
    s.world.add_account(ANTHROPIC, "spare");
    out_until(&s, ANTHROPIC, "spare", mins(100));
    let mut sub = s.subscribe(None, None).await;
    let (sign_in, _) = begin(&mut s, CODE).await;
    s.world.sign_in(CODE, "spare");
    // The watch sees the new login before the sign-in finishes, and leaves the check to the finish.
    s.login_file_changed(CODE).await;
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("spare"));

    let (name, in_use, out) = signed_in(s.finish_sign_in(&sign_in).await);

    assert_eq!((name.as_str(), in_use), ("spare", false));
    let out = out.expect("the result says the account is out");
    assert_eq!(
        out.then,
        AfterSignedInOut::Switched {
            to: id(ANTHROPIC, "work")
        }
    );
    assert_eq!(
        out.message,
        "claude-code: spare is out until 1:40 PM, so hotswap switched to work"
    );
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    assert!(s.world.saved_login(CODE, "spare").is_some());
    assert!(s.logged_line("claude-code: signed in, the active account is out (5h 100%): spare -> work"));
    assert_eq!(s.world.usage_calls(ANTHROPIC, "spare"), 1);
    let switches: Vec<SwitchTrigger> = sub
        .events()
        .into_iter()
        .filter_map(|envelope| match envelope.event {
            Event::Switched { trigger, .. } => Some(trigger),
            _ => None,
        })
        .collect();
    assert_eq!(switches.last(), Some(&SwitchTrigger::UsageLimit));
}

#[tokio::test]
async fn signing_in_to_an_out_codex_account_switches_away_and_says_so() {
    let mut s = Scenario::two(CODEX).await;
    s.world.add_account(OPENAI, "spare");
    out_until(&s, OPENAI, "spare", mins(100));

    let (name, in_use, out) = signed_in(log_in(&mut s, CODEX, "spare").await);

    assert_eq!((name.as_str(), in_use), ("spare", false));
    assert_eq!(
        out.map(|out| out.message).as_deref(),
        Some("codex: spare is out until 1:40 PM, so hotswap switched to work")
    );
    assert_eq!(s.world.active_handle(CODEX).as_deref(), Some("work"));
    // The sign-in installed the new login, and the check moved off it.
    assert_eq!(s.switches(CODEX), 2);
    let restarts = s
        .world
        .actions()
        .iter()
        .filter(|action| **action == Action::RestartDaemon)
        .count();
    assert_eq!(restarts, 2);
}

#[tokio::test]
async fn signing_in_to_an_out_account_with_no_other_room_stays_and_says_when_it_is_back() {
    let mut s = Scenario::two(CODE).await;
    out_until(&s, ANTHROPIC, "work", mins(200));
    out_until(&s, ANTHROPIC, "personal", mins(300));
    s.world.add_account(ANTHROPIC, "spare");
    out_until(&s, ANTHROPIC, "spare", mins(100));

    let (name, in_use, out) = signed_in(log_in(&mut s, CODE, "spare").await);

    assert_eq!((name.as_str(), in_use), ("spare", true));
    let out = out.expect("the result says the account is out");
    assert_eq!(out.then, AfterSignedInOut::NoAccountWithRoom);
    assert_eq!(out.back_at, Some((s.world.now() + mins(100)).into()));
    assert_eq!(
        out.message,
        "claude-code: spare is out until 1:40 PM, and no other account has room, so hotswap stays on it"
    );
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("spare"));
    assert!(s.logged_line("claude-code: signed in, spare is out (5h 100%), staying: no other account has room"));
}

#[tokio::test]
async fn signing_in_with_auto_swap_off_does_not_switch_but_says_the_account_is_out() {
    let mut s = Scenario::two(CODEX).await;
    auto_swap_off(&mut s).await;
    s.world.add_account(OPENAI, "spare");
    out_until(&s, OPENAI, "spare", mins(100));

    let (name, in_use, out) = signed_in(log_in(&mut s, CODEX, "spare").await);

    assert_eq!((name.as_str(), in_use), ("spare", true));
    let out = out.expect("the result says the account is out");
    assert_eq!(out.then, AfterSignedInOut::AutoSwapOff);
    assert_eq!(
        out.message,
        "codex: spare is out until 1:40 PM, and auto-swap is off, so hotswap stays on it"
    );
    assert_eq!(s.world.active_handle(CODEX).as_deref(), Some("spare"));
    assert_eq!(s.switches(CODEX), 1);
    // Only the new account is read: nothing would switch to the others.
    assert_eq!(s.world.usage_calls(OPENAI, "work"), 0);
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 0);
}

#[tokio::test]
async fn signing_in_to_an_account_with_room_changes_nothing() {
    let mut s = Scenario::two(CODE).await;
    s.world.add_account(ANTHROPIC, "spare");

    let (name, in_use, out) = signed_in(log_in(&mut s, CODE, "spare").await);

    assert_eq!((name.as_str(), in_use, out), ("spare", true, None));
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("spare"));
    assert_eq!(s.world.usage_calls(ANTHROPIC, "spare"), 1);
    assert_eq!(s.world.usage_calls(ANTHROPIC, "work"), 0);
    assert_eq!(s.world.usage_calls(ANTHROPIC, "personal"), 0);
}

#[tokio::test]
async fn a_desktop_sign_in_reads_no_usage() {
    let mut s = Scenario::with_accounts(App::ClaudeDesktop, &["work"]).await;
    s.world.add_account(ANTHROPIC, "spare");
    out_until(&s, ANTHROPIC, "spare", mins(100));

    let (name, in_use, out) = signed_in(log_in(&mut s, App::ClaudeDesktop, "spare").await);

    assert_eq!((name.as_str(), in_use, out), ("spare", true, None));
    assert_eq!(s.world.usage_calls(ANTHROPIC, "spare"), 0);
}

#[tokio::test]
async fn a_noticed_login_to_an_out_account_switches_away() {
    let mut s = Scenario::two(CODE).await;
    s.world.add_account(ANTHROPIC, "spare");
    out_until(&s, ANTHROPIC, "spare", mins(100));
    let mut sub = s.subscribe(None, None).await;

    // As after `/login` in Claude Code.
    s.sign_in(CODE, "spare").await;

    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("work"));
    assert!(s.world.saved_login(CODE, "spare").is_some());
    assert!(s.logged_line("claude-code: login changed, the active account is out (5h 100%): spare -> work"));
    let switched = sub.events().into_iter().find_map(|envelope| match envelope.event {
        Event::Switched { from, to, trigger, .. } => Some((from, to, trigger)),
        _ => None,
    });
    assert_eq!(
        switched,
        Some((
            Some(id(ANTHROPIC, "spare")),
            id(ANTHROPIC, "work"),
            SwitchTrigger::UsageLimit
        ))
    );
    // hotswap's own switch changed the login files too, and that is no new login.
    s.login_file_changed(CODE).await;
    assert_eq!(s.world.usage_calls(ANTHROPIC, "spare"), 1);
    assert_eq!(s.switches(CODE), 1);
}

#[tokio::test]
async fn a_noticed_codex_login_that_is_out_checks_whether_the_app_runs_before_renewing_another_login() {
    let mut s = Scenario::two(CODEX).await;
    s.world.add_account(OPENAI, "spare");
    s.advance(SignedDuration::from_hours(9)).await;
    out_until(&s, OPENAI, "spare", mins(100));
    s.world.open_app(CODEX);
    s.world.fail_running_checks(CODEX);
    let work = s.world.saved_login(CODEX, "work").unwrap();
    let personal = s.world.saved_login(CODEX, "personal").unwrap();

    s.sign_in(CODEX, "spare").await;

    assert!(s.logged_text("couldn't tell whether the app runs"));
    assert_eq!(s.world.active_handle(CODEX).as_deref(), Some("spare"));
    assert!(s.world.saved_login(CODEX, "work").unwrap().same_as(&work));
    assert!(s.world.saved_login(CODEX, "personal").unwrap().same_as(&personal));
}

#[tokio::test]
async fn a_noticed_login_to_an_out_account_with_auto_swap_off_reads_nothing() {
    let mut s = Scenario::two(CODEX).await;
    auto_swap_off(&mut s).await;
    s.world.add_account(OPENAI, "spare");
    out_until(&s, OPENAI, "spare", mins(100));

    s.sign_in(CODEX, "spare").await;

    assert_eq!(s.world.active_handle(CODEX).as_deref(), Some("spare"));
    assert_eq!(s.world.usage_calls(OPENAI, "spare"), 0);
}

#[tokio::test]
async fn renewed_tokens_of_the_same_account_read_no_usage() {
    let mut s = Scenario::two(CODEX).await;
    s.world.renew_active(CODEX);
    s.login_file_changed(CODEX).await;
    assert_eq!(s.world.usage_calls(OPENAI, "personal"), 0);
}
