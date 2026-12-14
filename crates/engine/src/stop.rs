//! Stopping the engine from outside its loop, by a signal or a client's `daemon.shutdown`. A stop doesn't
//! queue behind the events before it: it reaches the loop even while a step waits on a port, and a step
//! that outlasts the grace is left unfinished, so a port that never answers can't keep the daemon running.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;

use hotswap_core::stop::STEP_GRACE;
use hotswap_core::time::shift;
use hotswap_protocol::request::Request;
use jiff::Timestamp;
use thiserror::Error;
use tokio::sync::{mpsc, watch};

use crate::api::Responder;
use crate::engine::{Event, EventSender, sleep_until};
use crate::ports::Clock;

/// Where clients' requests, and stops, reach a running engine. Each connection and the signal watch hold a
/// clone.
#[derive(Debug, Clone)]
pub struct Inbox {
    events: EventSender,
    /// Each stop asked, with the client to answer when a client asked.
    stops: mpsc::UnboundedSender<Option<Responder>>,
    /// Whether a stop has been asked, for whoever bounds how long it takes.
    asked: Arc<watch::Sender<bool>>,
}

/// The engine's end of the stops that an [`Inbox`] sends.
#[derive(Debug)]
pub struct Stops(mpsc::UnboundedReceiver<Option<Responder>>);

/// The engine's loop has ended, so nothing sent to it will be handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the daemon has stopped")]
pub struct Stopped;

impl Inbox {
    /// An inbox that hands requests to the loop on `events`, and the stops the loop reads.
    pub fn new(events: EventSender) -> (Self, Stops) {
        let (stops, receiver) = mpsc::unbounded_channel();
        let (asked, _) = watch::channel(false);
        let inbox = Self {
            events,
            stops,
            asked: Arc::new(asked),
        };
        (inbox, Stops(receiver))
    }

    /// Hands a client's request to the engine. `daemon.shutdown` goes ahead of the events already queued.
    ///
    /// # Errors
    ///
    /// Returns an error when the loop has ended.
    pub fn request(&self, request: Request, responder: Responder) -> Result<(), Stopped> {
        if matches!(request, Request::DaemonShutdown) {
            self.ask(Some(responder))
        } else {
            self.events
                .send(Event::Request { request, responder })
                .map_err(|_| Stopped)
        }
    }

    /// Asks the engine to stop, as a signal does.
    ///
    /// # Errors
    ///
    /// Returns an error when the loop has ended, which is what was asked.
    pub fn stop(&self) -> Result<(), Stopped> {
        self.ask(None)
    }

    /// Turns `true` once a stop has been asked, by a signal or by a client.
    pub fn stop_asked(&self) -> watch::Receiver<bool> {
        self.asked.subscribe()
    }

    fn ask(&self, asker: Option<Responder>) -> Result<(), Stopped> {
        self.asked.send_replace(true);
        self.stops.send(asker).map_err(|_| Stopped)
    }
}

impl Stops {
    /// Waits for the next stop asked, and answers the client that asked, if one did, that the daemon is
    /// shutting down; `None` once every inbox is gone.
    pub(crate) async fn next(&mut self) -> Option<()> {
        let asker = self.0.recv().await?;
        acknowledge(asker);
        Some(())
    }

    /// Answers the clients whose stops are still queued, as the loop ends.
    pub(crate) fn answer_queued(&mut self) {
        while let Ok(asker) = self.0.try_recv() {
            acknowledge(asker);
        }
    }
}

/// Tells the client that asked for a stop, if one did, that the daemon is shutting down.
fn acknowledge(asker: Option<Responder>) {
    if let Some(asker) = asker {
        asker.shutting_down();
    }
}

/// The time a stop must be done by when it is asked at `now`.
pub(crate) fn deadline(now: Timestamp) -> Timestamp {
    shift(now, STEP_GRACE)
}

/// Runs a step of the loop to its end, unless a stop is under way and its deadline passes first. A stop
/// asked meanwhile sets the deadline, and its client is answered at once. Returns whether the step
/// finished; one that didn't was dropped where it waited.
pub(crate) async fn step_within(
    step: impl Future<Output = ()>,
    stops: &mut Stops,
    clock: &impl Clock,
    stopping: &mut Option<Timestamp>,
) -> bool {
    let mut step = pin!(step);
    loop {
        tokio::select! {
            biased;
            () = &mut step => return true,
            Some(()) = stops.next() => {
                stopping.get_or_insert_with(|| deadline(clock.now()));
            }
            () = sleep_until(clock, *stopping) => return false,
        }
    }
}
