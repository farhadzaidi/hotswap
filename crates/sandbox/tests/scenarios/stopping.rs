//! Stopping the daemon's loop from outside, as a signal or a client's `daemon.shutdown` does: the stop goes
//! ahead of what is queued, a step that never ends is left after the grace, and every client hears of it.
// The helpers' steps fail their test when they fail.
#![allow(clippy::unwrap_used)]

use std::rc::Rc;

use hotswap_core::model::App;
use hotswap_core::stop::STEP_GRACE;
use hotswap_engine::{Engine, Inbox, Responder, Responses};
use hotswap_protocol::event::Event as ApiEvent;
use hotswap_protocol::reply::{DaemonMessage, Outcome};
use hotswap_protocol::request::Request;
use hotswap_sandbox::{FakePorts, World};

fn list() -> Request {
    Request::AccountsList {
        apps: None,
        refresh: false,
        environment: None,
    }
}

fn subscribe() -> Request {
    Request::EventsSubscribe {
        apps: None,
        environment: None,
    }
}

/// Sends a request through the inbox, as a client's connection does.
fn send(inbox: &Inbox, request: Request) -> Responses {
    let (responder, messages) = Responder::new();
    inbox.request(request, responder).unwrap();
    messages
}

/// Every message the client got, until the engine let go of it.
async fn all(messages: &mut Responses) -> Vec<DaemonMessage> {
    let mut all = Vec::new();
    while let Some(message) = messages.recv().await {
        all.push(message);
    }
    all
}

fn is_result(message: &DaemonMessage, kind: fn(&Outcome) -> bool) -> bool {
    matches!(message, DaemonMessage::Result { result } if kind(result))
}

fn is_stopping(message: &DaemonMessage) -> bool {
    matches!(message, DaemonMessage::Event(envelope) if envelope.event == ApiEvent::DaemonStopping)
}

#[tokio::test]
async fn a_stop_leaves_a_step_that_never_ends_and_tells_the_subscribers() {
    let world = Rc::new(World::new());
    let engine = Engine::load(FakePorts::new(&world)).unwrap();
    let (events, receiver) = hotswap_engine::channel();
    let (inbox, stops) = Inbox::new(events);
    let started = world.now();

    let client = async {
        let mut subscriber = send(&inbox, subscribe());
        let answer = subscriber.recv().await.unwrap();
        assert!(is_result(&answer, |result| matches!(
            result,
            Outcome::Subscribed { .. }
        )));
        // A login read that never returns, like a password-store read held by a prompt nobody sees.
        world.stall_login_reads(App::ClaudeCode);
        let mut stuck = send(&inbox, list());
        let mut stop = send(&inbox, Request::DaemonShutdown);
        (all(&mut subscriber).await, all(&mut stuck).await, all(&mut stop).await)
    };
    let ((subscriber, stuck, stop), ()) = tokio::join!(client, engine.run(receiver, stops));

    assert!(
        is_result(&stop[0], |result| *result == Outcome::ShuttingDown),
        "{stop:?}"
    );
    assert!(subscriber.last().is_some_and(is_stopping), "{subscriber:?}");
    // The list is never answered; its connection tells the client the daemon stopped.
    assert_eq!(stuck, []);
    assert!(world.now() <= started + STEP_GRACE);
    assert!(
        world
            .log_lines()
            .iter()
            .any(|line| line.contains("stopping without finishing accounts.list")),
        "{:?}",
        world.log_lines()
    );
}

#[tokio::test]
async fn a_signals_stop_ends_the_loop_while_a_step_never_ends() {
    let world = Rc::new(World::new());
    let engine = Engine::load(FakePorts::new(&world)).unwrap();
    let (events, receiver) = hotswap_engine::channel();
    let (inbox, stops) = Inbox::new(events);
    world.stall_login_reads(App::ClaudeCode);

    let client = async {
        let mut stuck = send(&inbox, list());
        // The step has started and waits on the login read.
        tokio::task::yield_now().await;
        inbox.stop().unwrap();
        all(&mut stuck).await
    };
    let (stuck, ()) = tokio::join!(client, engine.run(receiver, stops));

    assert_eq!(stuck, []);
    assert!(*inbox.stop_asked().borrow());
}

#[tokio::test]
async fn a_stop_answers_the_requests_queued_before_it_when_nothing_is_stuck() {
    let world = Rc::new(World::new());
    let engine = Engine::load(FakePorts::new(&world)).unwrap();
    let (events, receiver) = hotswap_engine::channel();
    let (inbox, stops) = Inbox::new(events);

    let mut queued = send(&inbox, Request::SettingsGet);
    let mut stop = send(&inbox, Request::DaemonShutdown);
    engine.run(receiver, stops).await;

    let queued = all(&mut queued).await;
    assert!(
        queued
            .iter()
            .any(|message| is_result(message, |result| matches!(result, Outcome::Settings { .. }))),
        "{queued:?}"
    );
    let stop = all(&mut stop).await;
    assert!(
        is_result(&stop[0], |result| *result == Outcome::ShuttingDown),
        "{stop:?}"
    );
    assert!(!world.log_lines().iter().any(|line| line.contains("without finishing")));
}

#[tokio::test]
async fn a_stop_asked_twice_answers_both_clients() {
    let world = Rc::new(World::new());
    let engine = Engine::load(FakePorts::new(&world)).unwrap();
    let (events, receiver) = hotswap_engine::channel();
    let (inbox, stops) = Inbox::new(events);

    let mut first = send(&inbox, Request::DaemonShutdown);
    let mut second = send(&inbox, Request::DaemonShutdown);
    engine.run(receiver, stops).await;

    for answer in [all(&mut first).await, all(&mut second).await] {
        assert!(
            is_result(&answer[0], |result| *result == Outcome::ShuttingDown),
            "{answer:?}"
        );
    }
}
