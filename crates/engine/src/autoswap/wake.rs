//! Answers that wait: a wake held until the session is on the new login, and a wait for the first account
//! back. Each is a timer that holds the client's responder, and each checks the state again when it
//! fires, because a switch or a setting may have changed meanwhile. A held wake also goes out early when
//! the session's transcript shows that Claude Code noticed the switch, which the daemon learns from a
//! watch on the transcripts of held wakes.

use std::collections::BTreeMap;
use std::path::PathBuf;

use hotswap_core::model::{AccountKey, App, SessionId};
use hotswap_core::output::messages;
use hotswap_core::session::hook::{HeadlessStop, HookEvent};
use hotswap_core::session::transcript;
use hotswap_core::switching::wait::{self, LimitHit, WaitEnd, WaitEndInput};
use jiff::Timestamp;

use crate::accounts::capture::Active;
use crate::accounts::switch::Target;
use crate::answer::{Answer, DoneReason, Progress};
use crate::api::Responder;
use crate::autoswap::hook::Waiter;
use crate::engine::{Engine, EngineError};
use crate::notice::{Notice, Trigger};
use crate::ports::{Clock, Ports, Transcripts};
use crate::timers::Timer;

/// A wake held for a client until it may go out.
#[derive(Debug)]
pub(crate) struct HeldWake {
    pub(crate) session: SessionId,
    pub(crate) responder: Responder,
    /// The headless sessions the session started that stopped at a limit; with none, the wake is the
    /// plain one.
    pub(crate) headless: Vec<HeadlessStop>,
    /// What the verdict's `switched` compares the active account with; `None` for a session that didn't
    /// fail, such as one woken about a headless session it started.
    pub(crate) failed_on: Option<FailedOn>,
    /// Where to read what the session did since its hook's event arrived; `None` without a transcript.
    pub(crate) transcript: Option<TranscriptMark>,
}

/// Where a session's transcript ended when its hook's event reached the daemon, and which hook that was.
/// What the session writes after it tells whether Claude Code noticed the switch, and whether the session
/// ran a turn of its own meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TranscriptMark {
    pub(crate) path: PathBuf,
    pub(crate) end: u64,
    pub(crate) event: HookEvent,
}

/// The account a session was on when it failed at a limit; `None` when hotswap couldn't identify it. A
/// wake carries it, because a wait can outlast the failure's record.
#[derive(Debug)]
pub(crate) struct FailedOn(pub(crate) Option<AccountKey>);

impl<P: Ports> Engine<P> {
    /// Answers the client with a wake once the settle time after the last switch has passed, so the
    /// session continues on the new login.
    pub(super) fn park_wake(&mut self, wake: HeldWake) {
        let now = self.now();
        let at = wait::wake_at(self.last_switch(App::ClaudeCode), self.settings.settle(), now);
        if at > now {
            self.debug(|| {
                format!(
                    "claude-code: session {} wakes at {at}, once the settle time has passed",
                    wake.session
                )
            });
        }
        self.hold_wake(at, wake);
    }

    /// Sets the wake's timer, telling the client when the wake goes out if that isn't now.
    fn hold_wake(&mut self, at: Timestamp, wake: HeldWake) {
        if at > self.now() {
            wake.responder.progress(Progress::Settling { until: at });
        }
        self.timers.add(at, Timer::Wake(wake));
    }

    /// Claude Code wrote to the transcripts of held wakes: each wake whose session recorded that it noticed
    /// the switch goes out now, instead of at the end of the settle time.
    pub(crate) async fn transcripts_written(&mut self, files: &[PathBuf]) {
        let written: Vec<(SessionId, TranscriptMark)> = self
            .timers
            .held_wakes()
            .filter_map(|wake| {
                let mark = wake.transcript.as_ref().filter(|mark| files.contains(&mark.path))?;
                Some((wake.session.clone(), mark.clone()))
            })
            .collect();
        for (session, mark) in written {
            let added = self.since_hook(Some(&mark)).await;
            if !self.on_new_login(added.as_deref()) {
                continue;
            }
            self.debug(|| format!("claude-code: session {session} noticed the switch, so its wake goes out now"));
            let noticed = |timer: &Timer| matches!(timer, Timer::Wake(wake) if wake.session == session && wake.transcript.as_ref() == Some(&mark));
            for timer in self.timers.take(noticed) {
                if let Timer::Wake(wake) = timer {
                    self.deliver_wake(wake).await;
                }
            }
        }
    }

    /// What the session wrote to its transcript since its hook's event arrived; `None` when there is no
    /// transcript, or it can't be read.
    async fn since_hook(&self, mark: Option<&TranscriptMark>) -> Option<Vec<u8>> {
        let mark = mark?;
        match self.ports.transcripts().read_from(&mark.path, mark.end).await {
            Ok(added) => added,
            Err(error) => {
                self.log(&format!("claude-code: couldn't read a transcript: {error}"));
                None
            }
        }
    }

    /// Whether a session that wrote `added` since its hook is on the login hotswap left active: the settle
    /// time has passed, or Claude Code recorded noticing the switch.
    fn on_new_login(&self, added: Option<&[u8]>) -> bool {
        let noticed = added.and_then(transcript::login_changed_at);
        wait::on_new_login(
            self.last_switch(App::ClaudeCode),
            self.settings.settle(),
            noticed,
            self.now(),
        )
    }

    /// A parked wake is due: sends it, unless its client went away, a switch landed meanwhile, the session
    /// ran a turn of its own since its hook, or it was woken moments ago.
    pub(crate) async fn deliver_wake(&mut self, wake: HeldWake) {
        let app = App::ClaudeCode;
        let session = &wake.session;
        if wake.responder.is_closed() {
            return self.debug(|| format!("{app}: dropped the wake for session {session}: its hook ended"));
        }
        let added = self.since_hook(wake.transcript.as_ref()).await;
        let now = self.now();
        if !self.on_new_login(added.as_deref()) {
            let at = wait::wake_at(self.last_switch(app), self.settings.settle(), now);
            self.debug(|| format!("{app}: a switch landed, so session {session} wakes at {at} instead"));
            return self.hold_wake(at, wake);
        }
        // Only the session's own work is done already; a wake about headless sessions it started still has
        // news for it.
        let ran_turn = wake
            .transcript
            .as_ref()
            .zip(added.as_deref())
            .is_some_and(|(mark, added)| transcript::ran_turn(added, mark.event));
        if ran_turn && wake.headless.is_empty() {
            self.debug(|| format!("{app}: dropped the wake for session {session}: it ran a turn since the limit"));
            return self.done(wake.responder, DoneReason::NothingToDo);
        }
        let HeldWake {
            session,
            responder,
            headless,
            failed_on,
            transcript: _,
        } = wake;
        if !wait::may_wake(self.state.last_wakes.get(&session).copied(), now) {
            self.debug(|| format!("{app}: session {session} was woken moments ago"));
            return self.done(responder, DoneReason::WokenRecently);
        }
        let active = self.state.app(app).last_active;
        let Some((account, name)) = active.and_then(|key| Some((key.clone(), self.name(app, &key)?))) else {
            self.log(&format!(
                "{app}: no wake for session {session}: the active account is unknown"
            ));
            return self.done(responder, DoneReason::AccountUnknown);
        };
        let tz = self.ports.clock().time_zone();
        let message = messages::headless(&headless, &name, now, &tz).unwrap_or_else(|| messages::wake(&name));
        let switched = failed_on.is_some_and(|FailedOn(failed_on)| failed_on.as_ref() != Some(&account));
        self.state.last_wakes.insert(session.clone(), now);
        self.debug(|| format!("{app}: woke session {session}"));
        self.notify(Notice::SessionResumed {
            app,
            session,
            account: account.clone(),
        });
        // A running Claude Code session picks up the new login by itself within the settle time.
        let wake = Answer::Continue {
            app,
            message,
            account,
            switched,
            restart: false,
        };
        self.answer(responder, Ok::<_, EngineError>(wake));
    }

    /// A wait for the first account back is over, or decides early because the app's login changed: reads
    /// usage again and wakes, switches and wakes, or ends without a wake. One that decides before `until`
    /// and finds no account back goes on waiting. Several sessions can wait at once; the first one
    /// switches, and the rest find the active account has room.
    pub(crate) async fn end_wait(&mut self, session: SessionId, waiter: Waiter, hit: LimitHit, until: Timestamp) {
        let app = App::ClaudeCode;
        if waiter.is_gone() {
            return self.debug(|| format!("{app}: dropped the wait for session {session}: its hook ended"));
        }
        let active = self.refresh_active(app).await;
        let key = active.key().cloned();
        let can_switch = !matches!(active, Active::Unreadable | Active::Unidentified(_));
        let targets = self.usage_targets(app);
        let (reads, check) = self
            .read_to_switch(app, targets, &BTreeMap::from([(app, active)]))
            .await;
        let candidates = self.candidates(app, &reads);
        let end = wait::end(&WaitEndInput {
            auto_swap: self.settings.auto_swap(app),
            logins: &candidates,
            active: key.as_ref(),
            hit: &hit,
            can_switch,
            threshold: self.settings.early_switch(),
            now: self.now(),
        });
        if wait::keeps_waiting(&end, until, self.now()) {
            self.debug(|| format!("{app}: no account is back yet, so session {session} waits until {until}"));
            return self.timers.add(
                until,
                Timer::WaitEnd {
                    session,
                    waiter,
                    hit,
                    until,
                },
            );
        }
        match end {
            WaitEnd::AutoSwapOff => {
                self.log(&format!("{app}: session {session} stops waiting: auto-swap is off"));
                self.waiter_done(waiter, DoneReason::AutoSwapOff);
            }
            WaitEnd::Wake | WaitEnd::WakeAfterReset => {
                self.log(&format!(
                    "{app}: the active account is back, so session {session} wakes"
                ));
                self.wake(session, waiter, FailedOn(hit.account));
            }
            WaitEnd::Switch { to } => match self
                .switch(check, Target::Saved(to), Trigger::AccountBack, "an account is back")
                .await
            {
                Ok(_) => self.wake(session, waiter, FailedOn(hit.account)),
                Err(error) => {
                    let error = self.describe(&error);
                    self.log(&format!(
                        "{app}: session {session} stops waiting: the switch failed: {error}"
                    ));
                    self.waiter_done(waiter, DoneReason::SwitchFailed);
                }
            },
            WaitEnd::NothingBack => {
                self.log(&format!("{app}: session {session} stops waiting: no account is back"));
                self.waiter_done(waiter, DoneReason::NoAccountBack);
            }
        }
    }

    /// A spent reset gave an account room: every wait for the first account back ends now, as at that
    /// account's reset time, so each session wakes, or switches and wakes, through `end_wait`. Returns how
    /// many sessions still waited.
    pub(super) fn end_waits_now(&mut self, app: App) -> usize {
        let now = self.now();
        let waiting = self.decide_waits_at(app, |_| now);
        if waiting > 0 {
            self.log(&format!(
                "{app}: a reset was spent, so {waiting} sessions waiting at the usage limit stop waiting"
            ));
        }
        waiting
    }

    /// The app's login changed, by a switch or by a login that came by itself, such as a new account signed
    /// in: every wait for the first account back decides again, so a session wakes on an account with room
    /// as it would at its wait's end. A switch's wake keeps its own settle time; a login that came by itself
    /// is given one here, so the sessions use it when they continue. A wait that finds no account back
    /// goes on to its end.
    pub(crate) fn login_changed_for_waits(&mut self, app: App, switched: bool) {
        let now = self.now();
        let settle = self.settings.settle();
        let waiting = self.decide_waits_at(app, |until| {
            if switched {
                now
            } else {
                wait::recheck_at(until, settle, now)
            }
        });
        if waiting > 0 {
            self.log(&format!(
                "{app}: the login changed, so {waiting} sessions waiting at the usage limit check again"
            ));
        }
    }

    /// Moves every wait for the first account back to the time `at` gives for its end, and returns how many
    /// sessions still wait. Only Claude Code sessions wait.
    fn decide_waits_at(&mut self, app: App, at: impl Fn(Timestamp) -> Timestamp) -> usize {
        if app != App::ClaudeCode {
            return 0;
        }
        let waits = self.timers.take(|timer| matches!(timer, Timer::WaitEnd { .. }));
        let mut waiting = 0;
        for timer in waits {
            if let Timer::WaitEnd { waiter, until, .. } = &timer {
                waiting += usize::from(!waiter.is_gone());
                let when = at(*until);
                self.timers.add(when, timer);
            }
        }
        waiting
    }

    /// With auto-swap off, every wait ends without a wake, and the wakes left for sessions are dropped.
    pub(crate) fn auto_swap_changed(&mut self) {
        let app = App::ClaudeCode;
        if self.settings.auto_swap(app) {
            return;
        }
        let waits = self.timers.take(|timer| matches!(timer, Timer::WaitEnd { .. }));
        let left = std::mem::take(&mut self.state.left_wakes).len();
        if waits.is_empty() && left == 0 {
            return;
        }
        self.log(&format!(
            "{app}: auto-swap is off, so {} waits end and {left} left wakes are dropped",
            waits.len()
        ));
        for timer in waits {
            if let Timer::WaitEnd { waiter, .. } = timer {
                self.waiter_done(waiter, DoneReason::AutoSwapOff);
            }
        }
    }
}
