//! `remote remove`: makes every remote session local, stops and forgets the orchestrator, signs the remote
//! config out, waits for Claude Code's background process of the remote config to exit, and deletes the
//! remote config and remote's settings and state.

use std::rc::Rc;

use hotswap_core::paths::CLAUDE_PROGRAM;
use hotswap_core::refusal::RemoteRefusal;
use hotswap_core::remote::command::Config;
use hotswap_core::remote::moves::{self as rules, Selection};
use hotswap_core::time::shift;
use jiff::SignedDuration;

use super::{APP, Moved, Waiter};
use crate::answer::{Answer, RemoteAnswer, Removed};
use crate::api::Responder;
use crate::engine::{Engine, EngineError};
use crate::ports::{ClaudeSessions, Clock, Ports, Processes, RemoteConfig};
use crate::state::RemoteRecord;
use crate::tasks::TaskDone;

/// How long `remote remove` waits for the remote config's background process, which exits five seconds
/// after its last session and client.
const BACKGROUND_EXIT: SignedDuration = SignedDuration::from_secs(15);

/// What became of the remote config's folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FolderRemoval {
    Deleted,
    /// It holds `~/.claude`, so it stays.
    Kept,
}

/// What the wait for the background process found.
pub(crate) struct RemoveDone {
    responder: Responder,
    removed: Removed,
    /// The background process that didn't exit, when one didn't.
    stuck: Option<u32>,
}

impl<P: Ports> Engine<P> {
    /// `remote.remove`: refuses inside the orchestrator, then makes every remote session local first.
    pub(crate) async fn remote_remove(&mut self, caller: Option<u32>, responder: Responder) {
        let remote_config = self
            .ports
            .remote_config()
            .config()
            .await
            .unwrap_or(serde_json::Value::Null);
        let anything =
            self.settings.remote.is_some() || self.state.remote.orchestrator.job.is_some() || !remote_config.is_null();
        if !anything {
            return self.answer(
                responder,
                Err::<Answer, _>(EngineError::from(RemoteRefusal::NotSetUp { needs_sign_in: false })),
            );
        }
        if self.inside_orchestrator(caller).await {
            return self.answer(
                responder,
                Err::<Answer, _>(EngineError::from(RemoteRefusal::InsideOrchestrator)),
            );
        }
        self.remote_off(Some(Selection::All), Vec::new(), Waiter::Remove(responder))
            .await;
    }

    /// Every remote session moved: unless one stayed remote, stops and forgets the orchestrator, and waits for
    /// the remote config's background process to exit before it signs out or deletes anything.
    pub(crate) async fn remove_after_moves(&mut self, sessions: Vec<Moved>, responder: Responder) {
        if sessions.iter().any(|moved| !moved.outcome.succeeded()) {
            let removed = Removed {
                sessions,
                orchestrator_stopped: false,
                signed_out: None,
                folder: None,
            };
            return self.answer(
                responder,
                Ok::<_, EngineError>(Answer::from(RemoteAnswer::Removed(removed))),
            );
        }
        let account = self.remote_account().await.ok().flatten();
        let orchestrator_stopped = self.stop_orchestrator(true).await;
        let background = self
            .ports
            .claude_sessions()
            .background_process(Config::Remote)
            .await
            .ok()
            .flatten();
        let removed = Removed {
            sessions,
            orchestrator_stopped,
            signed_out: account,
            folder: None,
        };
        let ports = Rc::clone(&self.ports);
        self.tasks.spawn(async move {
            let stuck = match background {
                Some(pid) if !exits_within(&*ports, pid, BACKGROUND_EXIT).await => Some(pid),
                _ => None,
            };
            TaskDone::Removed(Box::new(RemoveDone {
                responder,
                removed,
                stuck,
            }))
        });
    }

    /// The background process exited, or didn't: deletes the rest, or says why it didn't.
    pub(crate) async fn removed(&mut self, done: RemoveDone) {
        let RemoveDone {
            responder,
            mut removed,
            stuck,
        } = done;
        if let Some(pid) = stuck {
            let refusal = RemoteRefusal::DidNotStop {
                what: format!("Claude Code's background process for the remote config (pid {pid})"),
            };
            return self.answer(responder, Err::<Answer, _>(EngineError::from(refusal)));
        }
        self.sign_remote_out().await;
        removed.folder = Some(if self.remove_remote_folder().await {
            FolderRemoval::Deleted
        } else {
            FolderRemoval::Kept
        });
        self.settings.remote = None;
        self.state.remote = RemoteRecord::default();
        self.log(&format!("{APP}: remote: removed remote"));
        self.answer(
            responder,
            Ok::<_, EngineError>(Answer::from(RemoteAnswer::Removed(removed))),
        );
    }
}

/// Whether the process on `pid` stops running as `claude` within `wait`.
async fn exits_within<P: Ports>(ports: &P, pid: u32, wait: SignedDuration) -> bool {
    let clock = ports.clock();
    let until = shift(clock.now(), wait);
    loop {
        match ports.processes().info(pid).await {
            Ok(Some(process)) if process.command == CLAUDE_PROGRAM => {}
            Ok(_) => return true,
            // It can't be told; nothing is deleted on a guess.
            Err(_) => {}
        }
        let now = clock.now();
        if now >= until {
            return false;
        }
        clock.sleep_until(until.min(shift(now, rules::POLL))).await;
    }
}
