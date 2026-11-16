//! Holds: the sessions clients run themselves, each held for as long as the client keeps its connection open.
//! The daemon never continues a held session on its own (`core::switching::codex`). Holds live in memory only,
//! since no connection outlasts the daemon, and one whose client went away ends the next time holds are
//! looked at.

use std::mem;

use hotswap_core::model::{App, SessionId};
use hotswap_protocol::reply::{DaemonMessage, Outcome};

use super::Responder;
use crate::engine::Engine;
use crate::ports::Ports;

/// The open holds.
#[derive(Debug, Default)]
pub(crate) struct Holds {
    holders: Vec<Holder>,
}

#[derive(Debug)]
struct Holder {
    app: App,
    session: SessionId,
    /// Only kept to learn when the client goes away; nothing is sent on it after `session_held`.
    responder: Responder,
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
        self.holds.holders.push(Holder {
            app,
            session,
            responder,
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

    /// Ends every hold as the daemon stops, which closes their connections.
    pub(crate) fn end_holds(&mut self) {
        self.holds.holders.clear();
    }

    /// Ends the holds whose clients went away.
    fn end_closed_holds(&mut self) {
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
