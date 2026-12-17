//! The scenario tests: the real engine with a fake of every port and a fake clock, driven through the
//! API's requests as any client sends them. One module per area, and the helpers they share.

mod accounts;
mod api;
mod codex;
mod desktop;
mod doctor;
mod early;
mod events;
mod headless;
mod holds;
mod limits;
mod new_logins;
mod recovery;
mod renewals;
mod resets;
mod saved_logins;
mod session_moves;
mod sessions;
mod setup;
mod sign_in;
mod stalled;
mod state_file;
mod stopping;
mod switching;
mod usage;
mod waits;
mod wakes;

use hotswap_core::model::Service;
use hotswap_core::output::messages;
use hotswap_core::usage::{Usage, Window};
use hotswap_protocol::reply::Outcome;
use hotswap_sandbox::{Action, Reply, Scenario, Verdict, name};
use jiff::SignedDuration;

fn secs(seconds: i64) -> SignedDuration {
    SignedDuration::from_secs(seconds)
}

fn mins(minutes: i64) -> SignedDuration {
    SignedDuration::from_mins(minutes)
}

/// Whether the engine has nothing due within a week. The one timer an idle engine keeps renews saved logins
/// before they expire, weeks after a test signs in to them.
fn idle(s: &Scenario) -> bool {
    let week = SignedDuration::from_hours(7 * 24);
    s.engine().next_timer().is_none_or(|at| at > s.world.now() + week)
}

/// The verdict that wakes a session on `account`.
fn wake(account: &str) -> Verdict {
    Verdict::Wake(messages::wake(&name(account)))
}

/// The account's 5-hour window is full until `back_in` from now.
fn out_until(s: &Scenario, service: Service, handle: &str, back_in: SignedDuration) {
    let usage = Usage {
        five_hour: Some(Window {
            used_percent: 100.0,
            resets_at: Some(s.world.now() + back_in),
        }),
        weekly: None,
    };
    s.world.set_usage(service, handle, Ok(usage));
}

/// The Codex threads hotswap asked Codex's own daemon to continue, in order.
fn continued_threads(s: &Scenario) -> Vec<String> {
    s.world
        .actions()
        .into_iter()
        .filter_map(|action| match action {
            Action::ContinuedThread { thread, .. } => Some(thread),
            _ => None,
        })
        .collect()
}

/// The message of a request the engine refused.
fn refusal(reply: Reply) -> String {
    match reply {
        Err(error) => error.message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// The account a request switched to.
fn switched_to(reply: &Reply) -> &str {
    match reply {
        Ok(Outcome::Switched { account, .. }) => &account.name,
        other => panic!("expected a switch, got {other:?}"),
    }
}

/// The usage-limit note Claude Code adds to a session instead of failing its turn.
fn limit_note(uuid: &str) -> String {
    format!(
        r#"{{"type":"user","isMeta":true,"uuid":"{uuid}","message":{{"role":"user","content":"[Usage limit reached. Your limit resets at 3pm.]"}}}}"#
    )
}
