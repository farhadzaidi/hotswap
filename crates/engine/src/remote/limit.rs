//! The remote account's usage limit: a turn on the remote config that ends at the limit makes the remote
//! sessions local, where they go on under the active account, and when it was the orchestrator's own turn,
//! notes when to restart it.

use std::collections::BTreeMap;

use hotswap_core::remote::command::Config;
use hotswap_core::remote::moves::{self as rules, Selection};
use hotswap_core::remote::orchestrator::LIMIT_FALLBACK;
use hotswap_core::remote::setup;
use hotswap_core::time::shift;
use hotswap_core::usage::Status;
use hotswap_core::usage::cache::Read;
use jiff::Timestamp;

use super::{APP, Waiter};
use crate::answer::DoneReason;
use crate::api::Responder;
use crate::autoswap::hook::TurnEnd;
use crate::engine::Engine;
use crate::ports::{Ports, RemoteConfig};

/// The remote account's usage, read fresh.
enum Room {
    /// It has room: the failure was a short rate limit.
    Left(String),
    /// It is out, until the time a window resets, when that is known.
    Out(Option<Timestamp>),
}

impl<P: Ports> Engine<P> {
    /// A turn ended in a session on the remote config. A client that doesn't wait is answered at once.
    pub(crate) async fn remote_turn_ended(&mut self, turn: TurnEnd, responder: Responder) {
        let responder = if turn.waits {
            Some(responder)
        } else {
            self.done(responder, DoneReason::HandedOff);
            None
        };
        let reason = self.remote_limit(&turn).await;
        if let Some(responder) = responder {
            self.done(responder, reason);
        }
    }

    /// Makes the remote sessions local when the turn ended at the remote account's limit, and says whether
    /// it did.
    async fn remote_limit(&mut self, turn: &TurnEnd) -> DoneReason {
        if self.settings.remote.is_none() {
            return DoneReason::NothingToDo;
        }
        let notes = self.latest_notes(turn).await;
        if !self.is_limit(turn, notes.limit) {
            return DoneReason::NothingToDo;
        }
        let now = self.now();
        match self.remote_room().await {
            Room::Left(name) => {
                self.log(&format!(
                    "{APP}: remote: session {} hit a rate limit, but {name} has room; nothing moves",
                    turn.session_id
                ));
                return DoneReason::NothingToDo;
            }
            Room::Out(back) if self.state.remote.orchestrator.session_id.as_ref() == Some(&turn.session_id) => {
                let until = back.unwrap_or_else(|| shift(now, LIMIT_FALLBACK));
                self.state.remote.orchestrator.limit_until = Some(until);
                self.log(&format!(
                    "{APP}: remote: the orchestrator reached the usage limit; hotswap restarts it once the limit \
                     resets"
                ));
            }
            Room::Out(_) => {}
        }
        let remote = self.running(Config::Remote).await.unwrap_or_default();
        let orchestrator = self.orchestrator_session(&remote).map(|running| running.file.pid);
        let moving = remote
            .iter()
            .filter(|running| running.is_background() && Some(running.file.pid) != orchestrator)
            .count();
        // Only a move-back that has sessions to move takes the two-minute slot.
        if moving == 0 {
            return DoneReason::RemoteLimit;
        }
        if !rules::move_back_due(self.state.remote.moved_back_at, now) {
            self.debug(|| format!("{APP}: remote: the remote sessions are moving back already"));
            return DoneReason::RemoteLimit;
        }
        self.state.remote.moved_back_at = Some(now);
        self.log(&format!(
            "{APP}: remote: the remote account reached its usage limit in session {}; making the remote sessions \
             local",
            turn.session_id
        ));
        self.remote_off(Some(Selection::All), Vec::new(), Waiter::Limit).await;
        DoneReason::RemoteLimit
    }

    /// The remote account's usage, read fresh when hotswap has it saved for Claude Code. An account hotswap
    /// can't read counts as out, with no known reset.
    async fn remote_room(&mut self) -> Room {
        let Some(key) = self
            .ports
            .remote_config()
            .config()
            .await
            .ok()
            .and_then(|config| setup::remote_account(&config))
            .map(|account| account.key)
        else {
            return Room::Out(None);
        };
        if self.state.login(APP, &key).is_none() {
            return Room::Out(None);
        }
        let active = self.active(APP).await;
        let reads = self
            .read_usage(vec![(APP, key.clone())], &BTreeMap::from([(APP, active)]), true)
            .await;
        let now = self.now();
        match reads.get(&(APP, key.clone())).and_then(Read::usage) {
            Some(usage) if usage.status(now) != Status::Out => Room::Left(self.label(APP, &key)),
            Some(usage) => Room::Out(usage.back_at(now)),
            None => Room::Out(None),
        }
    }
}
