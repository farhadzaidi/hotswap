//! Codex turn ends, and limits found in Codex's rollouts without one: the check that may switch, and
//! continuing a thread that stopped at a usage limit once there is an account with room. A client that
//! waits gets the continuation as its verdict; otherwise Codex's own daemon continues the thread, unless a
//! client holds it and so continues it itself.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use hotswap_core::model::{AccountKey, AccountName, App, ThreadId};
use hotswap_core::output::messages;
use hotswap_core::session::rollout::{self, Marker};
use hotswap_core::session::transcript;
use hotswap_core::switching::codex::{self, ContinueInput};
use hotswap_core::switching::pick::UsageSign;

use crate::answer::{Answer, DoneReason};
use crate::api::Responder;
use crate::autoswap::hook::{TurnEnd, TurnKind};
use crate::engine::{Engine, EngineError};
use crate::notice::Notice;
use crate::ports::{AppControl, Ports, Transcripts};
use crate::state::HandledMarker;
use crate::timers::Timer;

const APP: App = App::Codex;

impl<P: Ports> Engine<P> {
    /// A Codex turn ended. A turn that reached a limit is checked at once with a fresh read; otherwise the
    /// early check runs when due. A thread that stopped at a limit continues once hotswap has switched.
    pub(super) async fn codex_turn_ended(&mut self, turn: TurnEnd, responder: Responder) {
        // A Codex session's ID is its thread's.
        let thread = &ThreadId::from(turn.session_id.clone());
        let limit_reached = self.codex_limit_reached(&turn, thread).await;
        if !(limit_reached && turn.waits) {
            // Only a limit leads to a verdict, and a switch quits the Codex app, which may be what ran the
            // hook, so the client has its answer before the check.
            let reason = if turn.waits {
                DoneReason::NothingToDo
            } else {
                DoneReason::HandedOff
            };
            self.done(responder, reason);
            self.turn_end_check(
                APP,
                if limit_reached {
                    UsageSign::Limit
                } else {
                    UsageSign::Ordinary
                },
            )
            .await;
            if limit_reached {
                self.plan_continuation(thread);
            }
            return;
        }
        // The account the thread stopped on, as far as hotswap knows, before the check may switch.
        let stopped_on = self.state.app(APP).last_active.clone();
        self.turn_end_check(APP, UsageSign::Limit).await;
        let verdict = self.continue_for_client(thread, stopped_on.as_ref()).await;
        self.answer(responder, Ok::<_, EngineError>(verdict));
    }

    /// Whether the turn reached a usage limit: the client says so, or the thread's transcript records a
    /// limit that wasn't handled yet.
    async fn codex_limit_reached(&mut self, turn: &TurnEnd, thread: &ThreadId) -> bool {
        // A marker is handled even when the client reported the limit, so later turn ends over it are
        // ordinary ones.
        let marker = match &turn.transcript_path {
            Some(path) => self.latest_codex_marker(path).await,
            None => None,
        };
        let new_marker = marker.is_some_and(|marker| self.claim_codex_marker(thread, marker));
        let limit_reached = new_marker || turn.kind == TurnKind::UsageLimit;
        if limit_reached {
            self.debug(|| format!("{APP}: thread {thread} stopped at a usage limit"));
        }
        limit_reached
    }

    /// Codex wrote to its rollouts. A turn that fails at a usage limit runs no hook, so a recent marker
    /// that no turn end handled is handled here, as a turn end that found it would: one check with a fresh
    /// read, then each thread's continuation.
    pub(crate) async fn codex_rollouts_written(&mut self, files: &[PathBuf]) {
        let mut threads = Vec::new();
        for file in files {
            let Some(thread) = file
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(rollout::thread_of)
                .map(ThreadId::from)
            else {
                continue;
            };
            let Some(marker) = self.latest_codex_marker(file).await else {
                continue;
            };
            if !marker.is_recent(self.now()) {
                self.debug(|| format!("{APP}: thread {thread}'s usage-limit marker is too old to act on"));
                continue;
            }
            if self.claim_codex_marker(&thread, marker) {
                self.log(&format!(
                    "{APP}: thread {thread} stopped at a usage limit without a turn end"
                ));
                threads.push(thread);
            }
        }
        if threads.is_empty() {
            return;
        }
        self.turn_end_check(APP, UsageSign::Limit).await;
        for thread in &threads {
            self.plan_continuation(thread);
        }
    }

    /// Records the thread's marker as handled, and says whether it was new. The marker stays in the
    /// rollout's tail for many turns, and both a turn end and the rollout watch see it, so it is handled
    /// once, by whichever comes first.
    fn claim_codex_marker(&mut self, thread: &ThreadId, marker: Marker) -> bool {
        let handled = self.state.handled_markers.get(thread).map(|handled| &handled.id);
        if !marker.is_new(handled) {
            self.debug(|| format!("{APP}: thread {thread}'s usage-limit marker was handled already"));
            return false;
        }
        let at = self.now();
        self.state
            .handled_markers
            .insert(thread.to_owned(), HandledMarker { id: marker.id, at });
        true
    }

    async fn latest_codex_marker(&self, path: &Path) -> Option<Marker> {
        match self.ports.transcripts().tail(path, transcript::TAIL_BYTES).await {
            Ok(tail) => rollout::latest_marker(&tail?.bytes),
            Err(error) => {
                self.log(&format!("{APP}: couldn't read a transcript: {error}"));
                None
            }
        }
    }

    /// The verdict for a client whose thread stopped at a limit: continue it now, when it is due a
    /// continuation and the active account has room. The client continues it in a new Codex process,
    /// because a running one keeps the login it started with, so nothing waits for Codex's own daemon.
    async fn continue_for_client(&mut self, thread: &ThreadId, stopped_on: Option<&AccountKey>) -> Answer {
        let input = self.continue_input(thread);
        if !codex::continuation_due(&input) {
            self.debug(|| format!("{APP}: thread {thread} isn't due a continuation"));
            return Answer::Done(if input.auto_swap {
                DoneReason::NothingToDo
            } else {
                DoneReason::AutoSwapOff
            });
        }
        let (account, name) = match self.continuation_account(thread, &input).await {
            Ok(found) => found,
            Err(reason) => return Answer::Done(reason),
        };
        let now = self.now();
        self.state.continued_threads.insert(thread.clone(), now);
        self.log(&format!("{APP}: thread {thread} continues on {name}"));
        self.notify(Notice::SessionResumed {
            app: APP,
            session: thread.clone().into(),
            account: account.clone(),
        });
        Answer::Continue {
            app: APP,
            message: messages::wake(&name),
            switched: stopped_on != Some(&account),
            account,
            restart: true,
        }
    }

    /// Sets a timer to continue the thread, when a switch or a spent reset since it was last continued makes
    /// it due, and says whether one is set. The timer leaves Codex's restarted daemon time to start. A thread a
    /// client holds is left to the client.
    fn plan_continuation(&mut self, thread: &ThreadId) -> bool {
        let input = self.continue_input(thread);
        if !codex::continuation_due(&input) {
            self.debug(|| format!("{APP}: thread {thread} isn't due a continuation"));
            return false;
        }
        if !codex::continues_itself(&input) {
            self.debug(|| format!("{APP}: thread {thread} is held by a client, so the client continues it"));
            return false;
        }
        let pending = |timer: &Timer| matches!(timer, Timer::ContinueThread { thread: pending } if pending == thread);
        if self.timers.any(pending) {
            return true;
        }
        let at = codex::continue_at(&input, self.now());
        self.debug(|| format!("{APP}: thread {thread} continues at {at}"));
        self.timers.add(
            at,
            Timer::ContinueThread {
                thread: thread.to_owned(),
            },
        );
        true
    }

    /// A spent reset gave an account room: each thread that stopped at a limit and wasn't continued since is
    /// planned a continuation, as a switch would have done. Returns how many continue.
    pub(super) fn continue_stalled_threads(&mut self, app: App) -> usize {
        if app != APP {
            return 0;
        }
        let stalled: Vec<ThreadId> = self
            .state
            .handled_markers
            .iter()
            .filter(|(thread, marker)| codex::is_stalled(marker.at, self.state.continued_threads.get(*thread).copied()))
            .map(|(thread, _)| thread.clone())
            .collect();
        let planned = stalled.iter().filter(|thread| self.plan_continuation(thread)).count();
        if planned > 0 {
            self.log(&format!(
                "{APP}: a reset was spent, so {planned} threads that stopped at a usage limit continue"
            ));
        }
        planned
    }

    /// A continuation is due: checks again, since a switch, a setting, or a client's hold may have changed
    /// meanwhile, and has Codex's daemon continue the thread on the active account.
    pub(crate) async fn continue_thread(&mut self, thread: ThreadId) {
        let input = self.continue_input(&thread);
        if !codex::continuation_due(&input) {
            return self.debug(|| format!("{APP}: thread {thread} no longer needs a continuation"));
        }
        if !codex::continues_itself(&input) {
            return self
                .debug(|| format!("{APP}: thread {thread} is held by a client now, so its continuation is dropped"));
        }
        let at = codex::continue_at(&input, self.now());
        if at > self.now() {
            self.debug(|| format!("{APP}: a switch landed, so thread {thread} continues at {at} instead"));
            return self.timers.add(at, Timer::ContinueThread { thread });
        }
        let Ok((account, name)) = self.continuation_account(&thread, &input).await else {
            return;
        };
        let now = self.now();
        self.state.continued_threads.insert(thread.clone(), now);
        let Some(control) = self.ports.app_control(APP) else {
            return;
        };
        match control.continue_thread(&thread, &messages::wake(&name)).await {
            Ok(()) => {
                self.log(&format!("{APP}: continued thread {thread} on {name}"));
                self.notify(Notice::SessionResumed {
                    app: APP,
                    session: thread.into(),
                    account,
                });
            }
            Err(error) => self.log(&format!("{} ({error})", messages::continue_failed(thread.as_str()))),
        }
    }

    /// The account a due continuation goes out on: the active one, when a read says it has room. When it
    /// can't go out, why, which is logged.
    async fn continuation_account(
        &mut self,
        thread: &ThreadId,
        input: &ContinueInput,
    ) -> Result<(AccountKey, AccountName), DoneReason> {
        let active = self.active(APP).await;
        let key = active.key().cloned();
        let reads = match &key {
            Some(key) => {
                self.read_usage(vec![(APP, key.clone())], &BTreeMap::from([(APP, active)]), false)
                    .await
            }
            None => BTreeMap::new(),
        };
        let candidates = self.candidates(APP, &reads);
        let active = key.and_then(|key| candidates.into_iter().find(|login| login.key == key));
        let name = active.as_ref().and_then(|active| self.name(APP, &active.key));
        match (active, name) {
            (Some(active), Some(name)) if codex::continues(input, Some(&active), self.now()) => Ok((active.key, name)),
            (active, _) => {
                let (why, reason) = if active.is_some() {
                    ("the active account has no room", DoneReason::NoAccountWithRoom)
                } else {
                    ("the active account is unknown", DoneReason::AccountUnknown)
                };
                self.log(&format!("{APP}: thread {thread} isn't continued: {why}"));
                Err(reason)
            }
        }
    }

    fn continue_input(&mut self, thread: &ThreadId) -> ContinueInput {
        ContinueInput {
            auto_swap: self.settings.auto_swap(APP),
            last_switch: self.last_switch(APP),
            last_reset: self.state.app(APP).last_reset,
            last_continued: self.state.continued_threads.get(thread).copied(),
            held: self.is_held(APP, &thread.clone().into()),
        }
    }
}
