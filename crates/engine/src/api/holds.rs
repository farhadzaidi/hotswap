//! Holds: the sessions clients run themselves, each held for as long as the client keeps its connection open.
//! The daemon never continues a held session on its own (`core::switching::codex`). Holds live in memory only,
//! since no connection outlasts the daemon. The loop learns at once when a hold's client goes away, so the log
//! tells when each hold ended.

use std::future::{Future, poll_fn};
use std::mem;
use std::pin::Pin;
use std::task::Poll;

use hotswap_core::model::{App, SessionId};
use hotswap_protocol::reply::{DaemonMessage, Outcome};

use super::{Rejection, Responder};
use crate::autoswap::hook::TurnEnd;
use crate::engine::Engine;
use crate::ports::Ports;

/// The open holds.
#[derive(Default)]
pub(crate) struct Holds {
    holders: Vec<Holder>,
}

struct Holder {
    app: App,
    session: SessionId,
    /// Only kept to learn when the client goes away; nothing is sent on it after `session_held`.
    responder: Responder,
    /// Ends once the client goes away, which wakes the loop.
    closed: Pin<Box<dyn Future<Output = ()>>>,
}

impl Holds {
    /// Returns once a hold's client has gone away. While none has, and while nothing is held, it never does.
    pub(crate) async fn closing(&mut self) {
        poll_fn(|cx| {
            // A client that went away is seen before its watch is polled, so a watch that ended is never polled
            // again: the hold is ended first.
            let any_closed = self
                .holders
                .iter_mut()
                .any(|holder| holder.responder.is_closed() || holder.closed.as_mut().poll(cx).is_ready());
            if any_closed { Poll::Ready(()) } else { Poll::Pending }
        })
        .await;
    }
}

impl<P: Ports> Engine<P> {
    /// Answers `session_held`, then keeps the responder until the client closes its connection.
    pub(super) fn hold(&mut self, app: App, session: SessionId, responder: Responder) {
        self.end_closed_holds();
        let result = Outcome::SessionHeld {
            app: app.into(),
            session_id: session.to_string(),
        };
        if responder.offer(DaemonMessage::Result { result }).is_err() {
            return;
        }
        self.debug(|| format!("{app}: {} is held by a client", held_session(app, &session)));
        let closed = Box::pin(responder.closed());
        self.holds.holders.push(Holder {
            app,
            session,
            responder,
            closed,
        });
    }

    /// Whether an open connection holds the session.
    pub(crate) fn is_held(&mut self, app: App, session: &SessionId) -> bool {
        self.end_closed_holds();
        self.holds
            .holders
            .iter()
            .any(|holder| holder.app == app && holder.session == *session)
    }

    /// Refuses a turn end that doesn't wait for its verdict, of a session a client holds. That client runs the
    /// session and needs the verdict to continue it, while the follow-up of a turn end handed off would be
    /// the daemon's, which leaves held sessions alone.
    pub(super) fn waits_if_held(&mut self, turn: TurnEnd) -> Result<TurnEnd, Rejection> {
        if !turn.waits && self.is_held(turn.app, &turn.session_id) {
            return Err(Rejection::bad_request(
                "waits",
                "must be on for a session a client holds, since that client continues the session itself",
            ));
        }
        Ok(turn)
    }

    /// Ends every hold as the daemon stops, which closes their connections.
    pub(crate) fn end_holds(&mut self) {
        for Holder { app, session, .. } in mem::take(&mut self.holds.holders) {
            self.debug(|| {
                format!(
                    "{app}: {} is no longer held by a client, since the daemon stops",
                    held_session(app, &session)
                )
            });
        }
    }

    /// Waits until a hold's client goes away, then ends the holds whose clients went away.
    pub async fn finish_closed_hold(&mut self) {
        self.holds.closing().await;
        self.end_closed_holds();
    }

    /// Ends the holds whose clients went away. The loop runs it as soon as one goes away (`Holds::closing`).
    pub(crate) fn end_closed_holds(&mut self) {
        let (closed, open): (Vec<Holder>, Vec<Holder>) = mem::take(&mut self.holds.holders)
            .into_iter()
            .partition(|holder| holder.responder.is_closed());
        self.holds.holders = open;
        for Holder { app, session, .. } in closed {
            self.debug(|| format!("{app}: {} is no longer held by a client", held_session(app, &session)));
        }
    }
}

/// How the log names a held session: Codex's sessions are threads.
fn held_session(app: App, session: &SessionId) -> String {
    if app == App::Codex {
        format!("thread {session}")
    } else {
        format!("session {session}")
    }
}
