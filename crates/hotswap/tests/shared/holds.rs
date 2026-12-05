//! A host's hold on the real daemon: the connection stays open with nothing more on it, the daemon closes it
//! as it stops, and the log says when each hold ends.

use std::io::Read;
use std::thread;
use std::time::Duration;

use hotswap_protocol::accounts::App;
use hotswap_protocol::frame::read_frame;
use hotswap_protocol::reply::{DaemonMessage, Outcome};
use serde_json::{Value, json};

use super::{Endpoint, eventually, logs};
use crate::Machine;

/// How long a held connection is watched for anything more coming on it.
const QUIET: Duration = Duration::from_millis(300);

fn hold_request() -> Value {
    json!({"type": "session.hold", "app": "codex", "session": {"id": "host-thread"}})
}

/// Starts the daemon with detailed logging on, which notes when holds start and end.
fn daemon_logging_holds(machine: &Machine) -> Endpoint {
    let endpoint = Endpoint::start(machine);
    let set = endpoint.call(&json!({"type": "settings.set_debug", "log": true, "early_switch": null}));
    assert!(
        matches!(
            set,
            DaemonMessage::Result {
                result: Outcome::Settings { .. }
            }
        ),
        "{set:?}"
    );
    endpoint
}

/// Holds the thread, and checks the daemon's answer.
fn hold(endpoint: &Endpoint) -> super::Connection {
    let mut held = endpoint.open(&hold_request());
    let answer: DaemonMessage = read_frame(&mut held).unwrap();
    assert!(
        matches!(
            &answer,
            DaemonMessage::Result { result: Outcome::SessionHeld { app: App::Codex, session_id } }
                if session_id == "host-thread"
        ),
        "{answer:?}"
    );
    held
}

#[test]
fn a_host_holds_a_session_on_a_connection_that_stays_open_until_the_daemon_stops() {
    let machine = Machine::new();
    let endpoint = daemon_logging_holds(&machine);
    let mut held = hold(&endpoint);
    // A read that blocks until the connection closes, which only the daemon's stop does.
    let rest = thread::spawn(move || {
        let mut rest = Vec::new();
        held.read_to_end(&mut rest).unwrap();
        rest
    });

    thread::sleep(QUIET);
    assert!(!rest.is_finished(), "the connection stays open with nothing more on it");
    let stopped = endpoint.call(&json!({"type": "daemon.shutdown"}));

    assert!(
        matches!(
            stopped,
            DaemonMessage::Result {
                result: Outcome::ShuttingDown
            }
        ),
        "{stopped:?}"
    );
    assert!(eventually(|| rest.is_finished()), "the daemon closes it as it stops");
    assert_eq!(rest.join().unwrap(), b"", "sending nothing first");
    assert!(logs(
        &machine,
        "codex: thread host-thread is no longer held by a client, since the daemon stops"
    ));
}

#[test]
fn a_hold_ends_in_the_log_as_soon_as_its_host_closes_the_connection() {
    let machine = Machine::new();
    let endpoint = daemon_logging_holds(&machine);
    let held = hold(&endpoint);
    assert!(logs(&machine, "codex: thread host-thread is held by a client"));

    drop(held);

    assert!(logs(
        &machine,
        "codex: thread host-thread is no longer held by a client"
    ));
}
