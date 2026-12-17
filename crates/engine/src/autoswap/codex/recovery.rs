//! Client-run turns. A hold protects the connection. The turn claim protects the gap
//! between losing a connection and opening a new one, including a daemon restart.

use std::path::Path;

use hotswap_core::model::ThreadId;
use hotswap_core::output::messages;
use hotswap_core::session::{rollout, transcript};
use hotswap_core::switching::{codex, pick::UsageSign};

use super::APP;
use crate::answer::{Answer, DoneReason};
use crate::autoswap::hook::TurnEnd;
use crate::engine::{Engine, EngineError};
use crate::notice::Notice;
use crate::ports::{Ports, StoreFile, Transcripts};
use crate::state::{ClientStage, ClientTurn};

#[derive(PartialEq, Eq)]
pub(crate) enum Action {
    Track,
    Limit,
    Retry,
    Confirm,
    Cancel,
}

const CLOSED: Answer = Answer::Done(DoneReason::RecoveryClosed);
const OK: Answer = Answer::Done(DoneReason::NothingToDo);

impl<P: Ports> Engine<P> {
    pub(super) async fn latest_start(&self, path: &Path) -> Option<String> {
        // Tool output can put a turn start beyond the usual marker window.
        // Widen only on demand, with a hard limit even for a huge history.
        for size in [transcript::TAIL_BYTES, 1024 * 1024, 8 * 1024 * 1024] {
            let tail = self.ports.transcripts().tail(path, size).await.ok()??;
            let complete = tail.end <= size;
            let lines = if complete {
                &tail.bytes[..]
            } else {
                // The first record can start in the middle of a quoted string.
                tail.bytes.splitn(2, |&b| b == b'\n').nth(1).unwrap_or_default()
            };
            let id = rollout::latest_turn(lines);
            if complete || id.is_some() {
                return id;
            }
        }
        None
    }

    // The loop's normal end-of-step save is too late for a grant. No caller
    // may act on it until a replacement daemon would also refuse a duplicate.
    fn persist_turn(&mut self, thread: &ThreadId, turn: ClientTurn) -> Result<(), EngineError> {
        let previous = self.state.client_turns.insert(thread.clone(), turn);
        if let Err(error) = self.save(StoreFile::State) {
            self.state.client_turns.remove(thread);
            if let Some(previous) = previous {
                self.state.client_turns.insert(thread.clone(), previous);
            }
            return Err(error);
        }
        Ok(())
    }

    pub(crate) async fn recover(
        &mut self,
        end: TurnEnd,
        turn: String,
        claim: String,
        action: Action,
    ) -> Result<Answer, EngineError> {
        if end.bypasses_saved_login {
            return Ok(Answer::Done(DoneReason::SetupProblem));
        }
        let thread = ThreadId::from(end.session_id.clone());
        let existing = self.state.client_turns.get(&thread).cloned();
        if action == Action::Track {
            if let Some(owner) = existing {
                if owner.turn == turn {
                    return Ok(if owner.claim == claim && owner.stage == ClientStage::Running {
                        OK
                    } else {
                        CLOSED
                    });
                }
                // An old registration arriving late cannot replace a newer one.
                let Some(path) = end.transcript_path.as_deref() else {
                    return Ok(CLOSED);
                };
                if owner.rollout.as_deref().is_some_and(|recorded| recorded != path)
                    || self.rollout_thread(path).await.as_ref() != Some(&thread)
                    || self.latest_start(path).await.as_ref() != Some(&turn)
                {
                    return Ok(CLOSED);
                }
            }
            self.persist_turn(
                &thread,
                ClientTurn {
                    turn,
                    rollout: end.transcript_path,
                    claim,
                    at: self.now(),
                    stage: ClientStage::Running,
                },
            )?;
            return Ok(OK);
        }

        let Some(mut owner) = existing.filter(|owner| owner.turn == turn && owner.claim == claim) else {
            return Ok(CLOSED);
        };
        match (&owner.stage, action) {
            (ClientStage::Closed, _) => return Ok(CLOSED),
            (_, Action::Cancel) => {
                owner.stage = ClientStage::Closed;
                self.persist_turn(&thread, owner)?;
                return Ok(OK);
            }
            (ClientStage::Offered(account), Action::Confirm) => {
                let account = account.clone();
                owner.stage = ClientStage::Closed;
                let now = self.now();
                let prior = self.state.continued_threads.insert(thread.clone(), now);
                if let Err(error) = self.persist_turn(&thread, owner) {
                    self.state.continued_threads.remove(&thread);
                    if let Some(prior) = prior {
                        self.state.continued_threads.insert(thread, prior);
                    }
                    return Err(error);
                }
                self.notify(Notice::SessionResumed {
                    app: APP,
                    session: thread.into(),
                    account,
                });
                return Ok(OK);
            }
            (ClientStage::Running | ClientStage::Waiting, Action::Limit) | (ClientStage::Waiting, Action::Retry) => {}
            _ => return Ok(CLOSED),
        }
        self.offer_recovery(&thread, &end, owner).await
    }

    async fn offer_recovery(
        &mut self,
        thread: &ThreadId,
        end: &TurnEnd,
        mut owner: ClientTurn,
    ) -> Result<Answer, EngineError> {
        let Some(path) = end.transcript_path.as_deref() else {
            return Ok(CLOSED);
        };
        if owner.rollout.as_deref().is_some_and(|recorded| recorded != path)
            || self.rollout_thread(path).await.as_ref() != Some(thread)
            || self.latest_start(path).await.as_ref() != Some(&owner.turn)
            || self.is_subagent(path).await
        {
            return Ok(CLOSED);
        }
        let stopped_on = self.state.app(APP).last_active.clone();
        if owner.stage == ClientStage::Running {
            owner.rollout = Some(path.to_owned());
            owner.stage = ClientStage::Waiting;
            self.persist_turn(thread, owner.clone())?;
            self.codex_limit_reached(end, thread).await;
            self.turn_end_check(APP, UsageSign::Limit).await;
        }
        let input = self.continue_input(thread);
        if !input.auto_swap {
            return Ok(Answer::Done(DoneReason::AutoSwapOff));
        }
        if !codex::continuation_due(&input) {
            return Ok(Answer::Done(DoneReason::NoAccountWithRoom));
        }
        let (account, name) = match self.continuation_account(thread, &input).await {
            Ok(found) => found,
            Err(reason) => return Ok(Answer::Done(reason)),
        };
        // Account checks can take time. An external writer may have taken over meanwhile.
        if self.latest_start(path).await.as_ref() != Some(&owner.turn) {
            return Ok(CLOSED);
        }
        owner.stage = ClientStage::Offered(account.clone());
        self.persist_turn(thread, owner)?;
        Ok(Answer::Continue {
            app: APP,
            message: messages::wake(&name),
            switched: stopped_on.as_ref() != Some(&account),
            account,
            restart: true,
        })
    }
}
