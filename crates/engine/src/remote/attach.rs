//! The attach queue: a move queues an attach for each terminal that showed the session, and the shell hook
//! in that terminal claims it at its next prompt. The daemon keeps each queued attach in memory, with a
//! timer that ends it, and a marker file the hook checks for; a daemon that restarts drops them all.

use std::collections::BTreeMap;

use hotswap_core::model::{JobId, SessionId};
use hotswap_core::remote::attach::{ATTACH_LIFE, TerminalKey};
use hotswap_core::remote::command::Config;
use hotswap_core::remote::moves::{self as rules, Selection};
use hotswap_core::time::shift;
use jiff::Timestamp;

use super::{APP, Running};
use crate::answer::{Answer, RemoteAnswer};
use crate::api::Responder;
use crate::engine::{Engine, EngineError};
use crate::ports::{AttachMarkers, Ports};
use crate::remote::Moved;
use crate::timers::Timer;

/// The attaches queued now, by terminal.
#[derive(Debug, Default)]
pub(crate) struct Attaches(BTreeMap<TerminalKey, Queued>);

#[derive(Debug)]
struct Queued {
    session_id: SessionId,
    at: Timestamp,
    /// What the move came to, once it ended.
    ready: Option<Ready>,
    /// The hook client that claimed it before the move ended.
    claim: Option<Responder>,
}

#[derive(Debug)]
enum Ready {
    Attach {
        name: Option<String>,
        config: Config,
        job: JobId,
    },
    Failed(String),
}

impl<P: Ports> Engine<P> {
    /// Queues an attach of the session for a terminal, replacing one queued there before.
    pub(crate) fn queue_attach(&mut self, key: TerminalKey, session_id: &SessionId) {
        if let Err(error) = self.ports.attach_markers().mark(&key) {
            self.log(&format!("{APP}: remote: couldn't queue an attach for {key}: {error}"));
            return;
        }
        let at = self.now();
        self.timers
            .add(shift(at, ATTACH_LIFE), Timer::AttachEnds { key: key.clone(), at });
        let replaced = self.remote.attaches.0.insert(
            key,
            Queued {
                session_id: session_id.clone(),
                at,
                ready: None,
                claim: None,
            },
        );
        // A claim of the attach this one replaces would otherwise never hear back.
        if let Some(claim) = replaced.and_then(|queued| queued.claim) {
            self.answer(claim, Ok::<_, EngineError>(RemoteAnswer::NothingQueued(None).into()));
        }
    }

    /// A move ended: each attach queued for the session gets its command, or ends with the move's result.
    /// Returns whether a terminal had claimed one already.
    pub(crate) fn attaches_moved(&mut self, moved: &Moved) -> bool {
        let keys: Vec<TerminalKey> = self
            .remote
            .attaches
            .0
            .iter()
            .filter(|(_, queued)| queued.session_id == moved.id && queued.ready.is_none())
            .map(|(key, _)| key.clone())
            .collect();
        let mut claimed = false;
        for key in keys {
            let ready = match (&moved.job, moved.outcome.succeeded()) {
                (Some(job), true) => Ready::Attach {
                    name: moved.name.clone(),
                    config: moved.to,
                    job: job.clone(),
                },
                _ => Ready::Failed(moved.line()),
            };
            let Some(queued) = self.remote.attaches.0.get_mut(&key) else {
                continue;
            };
            match queued.claim.take() {
                Some(responder) => {
                    claimed = true;
                    self.remote.attaches.0.remove(&key);
                    let answer = self.attach_answer(&moved.id, ready);
                    self.answer(responder, Ok::<_, EngineError>(answer));
                }
                None if matches!(ready, Ready::Failed(_)) => self.end_attach(&key),
                None => queued.ready = Some(ready),
            }
        }
        claimed
    }

    /// `remote.attach` with a terminal key: the hook client claims what is queued for its terminal, and gets
    /// the attach command once the move has started the session.
    pub(crate) fn claim_attach(&mut self, key: &TerminalKey, responder: Responder) {
        let Some(queued) = self.remote.attaches.0.get_mut(key) else {
            return self.answer(
                responder,
                Ok::<_, EngineError>(RemoteAnswer::NothingQueued(None).into()),
            );
        };
        let session_id = queued.session_id.clone();
        if let Some(ready) = queued.ready.take() {
            self.end_attach(key);
            let answer = self.attach_answer(&session_id, ready);
            self.answer(responder, Ok::<_, EngineError>(answer));
        } else {
            queued.claim = Some(responder);
            // Claimed: the next prompt in that terminal must not claim it again.
            if let Err(error) = self.ports.attach_markers().unmark(key) {
                self.log(&format!(
                    "{APP}: remote: couldn't remove the attach queued for {key}: {error}"
                ));
            }
        }
    }

    /// A queued attach's time is up: it ends, and a claim that still waits gets nothing.
    pub(crate) fn attach_ended(&mut self, key: &TerminalKey, at: Timestamp) {
        let Some(queued) = self.remote.attaches.0.get_mut(key).filter(|queued| queued.at == at) else {
            return;
        };
        let claim = queued.claim.take();
        self.end_attach(key);
        if let Some(responder) = claim {
            self.answer(
                responder,
                Ok::<_, EngineError>(RemoteAnswer::NothingQueued(None).into()),
            );
        }
    }

    fn end_attach(&mut self, key: &TerminalKey) {
        self.remote.attaches.0.remove(key);
        if let Err(error) = self.ports.attach_markers().unmark(key) {
            self.log(&format!(
                "{APP}: remote: couldn't remove the attach queued for {key}: {error}"
            ));
        }
    }

    fn attach_answer(&self, session_id: &SessionId, ready: Ready) -> Answer {
        match ready {
            Ready::Attach { name, config, job } => RemoteAnswer::Attach {
                session_id: session_id.clone(),
                name,
                command: self.attach_command(config, &job),
            }
            .into(),
            Ready::Failed(line) => RemoteAnswer::NothingQueued(Some(line)).into(),
        }
    }

    /// Removes the marker files a run before this one left: their attaches ended with it.
    pub(crate) fn clear_attaches(&self) {
        if let Err(error) = self.ports.attach_markers().clear() {
            self.log(&format!(
                "{APP}: remote: couldn't remove the attaches left from before: {error}"
            ));
        }
    }

    /// `remote.attach` with a session: the command that shows it, from among the background sessions of
    /// either config.
    pub(crate) async fn attach_named(&mut self, name: String) -> Result<Answer, EngineError> {
        self.remote_ready().await?;
        let mut sessions: Vec<Running> = Vec::new();
        for config in [Config::Remote, Config::Yours] {
            sessions.extend(self.running(config).await?.into_iter().filter(Running::is_background));
        }
        let named: Vec<(&str, Option<&str>)> = sessions
            .iter()
            .map(|running| (running.file.session_id.as_str(), running.file.name.as_deref()))
            .collect();
        let at = rules::select(&named, &Selection::Named(name))?;
        let found = at.first().and_then(|&at| sessions.get(at));
        let Some((running, job)) = found.and_then(|running| Some((running, running.job()?))) else {
            return Err(EngineError::missing("find the session's background job"));
        };
        Ok(RemoteAnswer::Attach {
            session_id: running.file.session_id.clone(),
            name: running.file.name.clone(),
            command: self.attach_command(running.config, &job),
        }
        .into())
    }
}
