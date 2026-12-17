//! Codex turn ends, and limits found in Codex's rollouts without one: the check that may switch, and
//! continuing a thread that stopped at a usage limit once an account becomes usable. A client that waits
//! gets the continuation as its verdict; otherwise Codex's own daemon continues the thread, unless a client
//! holds it and so continues it itself.

pub(crate) mod recovery;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use hotswap_core::model::{AccountKey, AccountName, App, ThreadId};
use hotswap_core::output::messages;
use hotswap_core::session::rollout::{self, Marker, Named};
use hotswap_core::session::transcript;
use hotswap_core::switching::codex::{self, ContinueInput, HandledLimit};
use hotswap_core::switching::pick::{Candidate, UsageSign};
use hotswap_core::usage::cache::Freshness;

use crate::answer::{Answer, DoneReason};
use crate::api::Responder;
use crate::autoswap::hook::{TurnEnd, TurnKind};
use crate::engine::{Engine, EngineError};
use crate::notice::Notice;
use crate::ports::{AppControl, Ports, Transcripts};
use crate::state::HandledMarker;
use crate::timers::Timer;

const APP: App = App::Codex;

/// How an account became usable, which makes the stalled threads due a continuation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Usable {
    /// The app switched to another account.
    Switch,
    /// A banked reset was spent.
    ResetSpent,
    /// A login hotswap didn't switch to arrived, and it isn't out.
    NewLogin,
    /// A saved account's windows reset, by its last reading.
    AccountBack,
}

impl fmt::Display for Usable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Usable::Switch => "the active account changed",
            Usable::ResetSpent => "a reset was spent",
            Usable::NewLogin => "a new login has room",
            Usable::AccountBack => "an account's windows reset",
        })
    }
}

/// What planning a thread's continuation did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    /// A continuation timer is set now.
    Set,
    /// One was set already.
    Pending,
    /// The thread isn't continued by hotswap now.
    None,
}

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
        let new_marker = match &turn.transcript_path {
            Some(path) => match self.latest_codex_marker(path).await {
                Some(marker) => self.claim_codex_marker(thread, marker, path).await,
                None => false,
            },
            None => false,
        };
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
            let Some(thread) = self.rollout_thread(file).await else {
                continue;
            };
            let Some(marker) = self.latest_codex_marker(file).await else {
                continue;
            };
            if !marker.is_recent(self.now()) {
                self.debug(|| format!("{APP}: thread {thread}'s usage-limit marker is too old to act on"));
                continue;
            }
            if self.claim_codex_marker(&thread, marker, file).await {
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

    /// The thread of a file Codex wrote in its rollouts folder: as its name says, or as its first line says
    /// when it is named like a rollout but its name doesn't. Such a file that says neither is logged once
    /// per run, since a limit in it goes unseen, and Codex writes to it often.
    async fn rollout_thread(&mut self, file: &Path) -> Option<ThreadId> {
        let name = file.file_name()?.to_string_lossy();
        match rollout::named(&name) {
            Named::Thread(thread) => return Some(ThreadId::from(thread)),
            Named::Other => return None,
            Named::Unknown => {}
        }
        let thread = match self
            .ports
            .transcripts()
            .first_line(file, rollout::FIRST_LINE_BYTES)
            .await
        {
            Ok(Some(line)) => rollout::thread_in_first_line(&line),
            // Gone since Codex wrote it, so it holds no limit to act on.
            Ok(None) => return None,
            Err(error) => {
                self.debug(|| format!("{APP}: couldn't read {}: {error}", file.display()));
                None
            }
        };
        if thread.is_none() && self.threadless_rollouts.insert(file.to_path_buf()) {
            self.log(&format!(
                "{APP}: couldn't tell which thread {} belongs to, so auto-swap at a usage limit may miss that thread",
                file.display()
            ));
        }
        thread.map(ThreadId::from)
    }

    /// Records the thread's marker as handled, and says whether it was new. The marker stays in the
    /// rollout's tail for many turns, and both a turn end and the rollout watch see it, so it is handled
    /// once, by whichever comes first. The record keeps the rollout, which tells later whether the thread ran
    /// again, and whether the thread is a sub-agent, which its parent continues.
    async fn claim_codex_marker(&mut self, thread: &ThreadId, marker: Marker, rollout: &Path) -> bool {
        let handled = self.state.handled_markers.get(thread).map(|handled| &handled.id);
        if !marker.is_new(handled) {
            self.debug(|| format!("{APP}: thread {thread}'s usage-limit marker was handled already"));
            return false;
        }
        // A later terminal turn can take over a client-created thread. The creator in
        // session_meta never changes. Only a new start is evidence of a handoff.
        if let Some(owner) = self.state.client_turns.get(thread)
            && marker.at >= owner.at
        {
            if owner.rollout.as_deref().is_some_and(|recorded| recorded != rollout) {
                // A conflicting file cannot transfer ownership. Leave either
                // continuation for the person who can inspect the histories.
                if let Some(owner) = self.state.client_turns.get_mut(thread) {
                    owner.stage = crate::state::ClientStage::Closed;
                }
            } else if self.latest_start(rollout).await.is_some_and(|id| id != owner.turn) {
                self.state.client_turns.remove(thread);
            }
        }
        let subagent = self.is_subagent(rollout).await;
        if subagent {
            self.debug(|| format!("{APP}: thread {thread} is a sub-agent, so its parent continues it"));
        }
        let handled = HandledMarker {
            id: marker.id,
            at: self.now(),
            rollout: Some(rollout.to_path_buf()),
            ran_again: false,
            subagent,
        };
        self.state.handled_markers.insert(thread.to_owned(), handled);
        true
    }

    /// Whether the rollout's first line says another thread spawned its thread. One that can't be read says it
    /// isn't, so the thread is continued as before.
    async fn is_subagent(&self, rollout: &Path) -> bool {
        match self
            .ports
            .transcripts()
            .first_line(rollout, rollout::FIRST_LINE_BYTES)
            .await
        {
            Ok(line) => line.is_some_and(|line| rollout::is_subagent_first_line(&line)),
            Err(error) => {
                self.debug(|| format!("{APP}: couldn't read {}: {error}", rollout.display()));
                false
            }
        }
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
        if self.state.client_turns.contains_key(thread) {
            return Answer::Done(DoneReason::NothingToDo);
        }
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

    /// Sets a timer to continue the thread, when an account becoming usable since it was last continued makes
    /// it due. The timer leaves Codex's restarted daemon time to start. A thread a client holds is left to the
    /// client.
    fn plan_continuation(&mut self, thread: &ThreadId) -> Plan {
        let input = self.continue_input(thread);
        // Said once, when its limit was handled.
        if input.subagent {
            return Plan::None;
        }
        if !codex::continuation_due(&input) {
            self.debug(|| format!("{APP}: thread {thread} isn't due a continuation"));
            return Plan::None;
        }
        if !codex::continues_itself(&input) {
            self.debug(|| format!("{APP}: thread {thread} is held by a client, so the client continues it"));
            return Plan::None;
        }
        let pending = |timer: &Timer| matches!(timer, Timer::ContinueThread { thread: pending } if pending == thread);
        if self.timers.any(pending) {
            return Plan::Pending;
        }
        let at = codex::continue_at(&input, self.now());
        self.debug(|| format!("{APP}: thread {thread} continues at {at}"));
        self.timers.add(
            at,
            Timer::ContinueThread {
                thread: thread.to_owned(),
            },
        );
        Plan::Set
    }

    /// An account became usable: each stalled thread is planned a continuation, so every way an account becomes
    /// usable continues the threads the same way. Nothing continues while auto-swap is off. Returns how many
    /// threads continue, counting those a continuation was planned for already.
    pub(crate) fn continue_stalled_threads(&mut self, app: App, why: Usable) -> usize {
        if app != APP || !self.settings.auto_swap(APP) {
            return 0;
        }
        // A switch is its own record of when an account became usable.
        if why != Usable::Switch {
            let now = self.now();
            self.state.app_mut(APP).last_usable = Some(now);
        }
        let plans: Vec<Plan> = self
            .stalled_threads()
            .iter()
            .map(|thread| self.plan_continuation(thread))
            .collect();
        let continuing = plans.iter().filter(|&&plan| plan != Plan::None).count();
        if plans.contains(&Plan::Set) {
            self.log(&format!(
                "{APP}: {why}, so {continuing} threads that stopped at a usage limit continue"
            ));
        }
        continuing
    }

    /// The threads that stopped at a limit and weren't continued since, and didn't run again some other way.
    fn stalled_threads(&self) -> Vec<ThreadId> {
        self.state
            .handled_markers
            .iter()
            .filter(|(thread, marker)| {
                let limit = HandledLimit {
                    at: marker.at,
                    ran_again: marker.ran_again,
                    subagent: marker.subagent,
                };
                let continued = self.state.continued_threads.get(*thread).copied();
                codex::is_stalled(&limit, continued)
            })
            .map(|(thread, _)| thread.clone())
            .collect()
    }

    /// While a thread is stalled and auto-swap is on, keeps one timer a minute past the earliest time a saved
    /// account that is out is back, by its last reading, so the thread continues once one is.
    pub(crate) fn set_account_back_timer(&mut self) {
        self.timers.take(|timer| matches!(timer, Timer::AccountBack));
        if !self.settings.auto_swap(APP) || self.stalled_threads().is_empty() {
            return;
        }
        // The last reading of each, however old: only its reset times matter here, and those don't age.
        let logins: Vec<Candidate> = self
            .state
            .logins(APP)
            .map(|(saved, login)| Candidate {
                key: saved.account.key.clone(),
                signed_out: login.meta.signed_out.as_ref().map(|mark| mark.reason),
                usage: login.usage.last_usage(),
                // Codex has no other app sharing its accounts.
                other_app: false,
            })
            .collect();
        if let Some(at) = codex::recheck_at(&logins, self.now()) {
            self.timers.add(at, Timer::AccountBack);
        }
    }

    /// A saved account is back by its last reading: the active account is checked as at a limit, with a fresh
    /// read, so one that is still out is switched off; then the stalled threads continue.
    pub(crate) async fn account_back(&mut self) {
        self.turn_end_check(APP, UsageSign::Limit).await;
        self.continue_stalled_threads(APP, Usable::AccountBack);
    }

    /// Whether the thread ran again since its handled limit: its rollout's latest turn no longer ends at a
    /// limit, or the rollout is gone. Such a thread is marked, so it is no longer stalled. A rollout that can't
    /// be read leaves the thread as it was.
    async fn ran_again(&mut self, thread: &ThreadId) -> bool {
        let Some(rollout) = self
            .state
            .handled_markers
            .get(thread)
            .and_then(|marker| marker.rollout.clone())
        else {
            return false;
        };
        let still_stopped = match self.ports.transcripts().tail(&rollout, transcript::TAIL_BYTES).await {
            Ok(tail) => tail.is_some_and(|tail| rollout::latest_marker(&tail.bytes).is_some()),
            Err(error) => {
                self.log(&format!("{APP}: couldn't read a transcript: {error}"));
                true
            }
        };
        if still_stopped {
            return false;
        }
        if let Some(marker) = self.state.handled_markers.get_mut(thread) {
            marker.ran_again = true;
        }
        self.log(&format!(
            "{APP}: thread {thread} ran again since its usage limit, so it isn't continued"
        ));
        true
    }

    /// A continuation is due: checks again, since a switch, a setting, a client's hold, or the thread itself
    /// may have changed meanwhile, and has Codex's daemon continue the thread on the active account.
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
        if self.ran_again(&thread).await {
            return;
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
        let active = self.refresh_active(APP).await;
        let key = active.key().cloned();
        let reads = match &key {
            Some(key) => {
                self.read_usage(
                    vec![(APP, key.clone())],
                    &BTreeMap::from([(APP, active)]),
                    Freshness::Recent,
                )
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
            last_usable: self.state.app(APP).last_usable,
            last_continued: self.state.continued_threads.get(thread).copied(),
            held: self.state.client_turns.contains_key(thread) || self.is_held(APP, &thread.clone().into()),
            subagent: self
                .state
                .handled_markers
                .get(thread)
                .is_some_and(|marker| marker.subagent),
        }
    }
}
