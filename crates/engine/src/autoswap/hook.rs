//! Turn ends: the verdict for the session, who waits for it, and for Claude Code, a turn that failed at a
//! usage limit or ended with a usage-limit note, and the limit decision.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use hotswap_core::model::{AccountKey, App, SessionId};
use hotswap_core::output::messages;
use hotswap_core::session;
use hotswap_core::session::hook::{HeadlessStop, HookEvent};
use hotswap_core::session::transcript::{self, NoteId, Notes};
use hotswap_core::switching::limit::{self, Failure, LimitInput, Outcome, Reason};
use hotswap_core::switching::pick::{Candidate, UsageSign};
use hotswap_core::switching::wait::{self, LimitHit};
use hotswap_core::time::format_time;
use jiff::Timestamp;

use crate::accounts::capture::Active;
use crate::accounts::switch::{RunCheck, Target};
use crate::accounts::usage::Reads;
use crate::answer::{Answer, DoneReason, Progress};
use crate::api::Responder;
use crate::autoswap::wake::{FailedOn, HeldWake, TranscriptMark};
use crate::engine::{Engine, EngineError};
use crate::notice::{Notice, Trigger};
use crate::ports::{Clock, Ports, Processes, Transcripts};
use crate::state::LeftWake;
use crate::timers::Timer;

/// A turn of a Claude Code or Codex session ended.
#[derive(Debug)]
pub(crate) struct TurnEnd {
    pub(crate) app: App,
    pub(crate) kind: TurnKind,
    pub(crate) session_id: SessionId,
    pub(crate) transcript_path: Option<PathBuf>,
    pub(crate) cwd: Option<String>,
    /// Whether the client waits for the verdict. One that doesn't, such as the hook of a headless
    /// session, whose exit code can't wake it, is answered at once, and the engine follows up itself.
    pub(crate) waits: bool,
    /// The app's process that ran the hook.
    pub(crate) app_pid: Option<u32>,
    /// The session's environment makes the app bypass its saved login, so the turn end does nothing.
    pub(crate) bypasses_saved_login: bool,
}

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TurnKind {
    Completed,
    /// The turn failed at a usage limit.
    UsageLimit,
}

impl TurnKind {
    /// The hook of Claude Code's that reports a turn that ended this way.
    fn hook_event(self) -> HookEvent {
        match self {
            TurnKind::Completed => HookEvent::Stop,
            TurnKind::UsageLimit => HookEvent::StopFailure,
        }
    }
}

impl fmt::Display for TurnKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TurnKind::Completed => "completed",
            TurnKind::UsageLimit => "hit a usage limit",
        })
    }
}

/// Who a limit decision's wake goes to.
#[derive(Debug)]
pub(crate) enum Waiter {
    /// A client, waiting on its connection for the verdict, and where its session's transcript ended when
    /// the turn end arrived.
    Client {
        responder: Responder,
        transcript: Option<TranscriptMark>,
    },
    /// A headless session whose client was answered at once, because a late verdict couldn't reach it. Its
    /// wakes are left for later turn ends.
    Headless(Handoff),
}

impl Waiter {
    /// Whether the waiting client went away, such as when its session ended. A headless handoff never
    /// does, because its client was answered already.
    pub(super) fn is_gone(&self) -> bool {
        matches!(self, Waiter::Client { responder, .. } if responder.is_closed())
    }

    /// Tells a waiting client where its verdict stands.
    fn progress(&self, progress: Progress) {
        if let Waiter::Client { responder, .. } = self {
            responder.progress(progress);
        }
    }
}

/// A headless session that stopped at a usage limit, and the session that started it.
#[derive(Debug)]
pub(crate) struct Handoff {
    stop: HeadlessStop,
    starter: Option<SessionId>,
}

/// What a usage limit leads to for the session.
enum AfterLimit {
    Done(DoneReason),
    /// Wake the session once the settle time has passed.
    Wake(FailedOn),
    /// Every account is out: decide again at `until`, after the first account is back at `first_back`.
    Wait {
        until: Timestamp,
        first_back: Timestamp,
        hit: LimitHit,
    },
}

impl<P: Ports> Engine<P> {
    /// Handles a turn end. The verdict may wait in a timer, so the handler sends it itself.
    pub(crate) async fn turn_ended(&mut self, turn: TurnEnd, responder: Responder) {
        let (app, kind, session) = (turn.app, turn.kind, turn.session_id.clone());
        if turn.bypasses_saved_login {
            self.debug(|| format!("{app}: session {session} bypasses the saved login, so its turn end does nothing"));
            return self.done(responder, DoneReason::SetupProblem);
        }
        let started = self.now();
        match app {
            App::ClaudeCode => self.claude_code_turn_ended(turn, responder).await,
            App::Codex => self.codex_turn_ended(turn, responder).await,
            // The desktop app has no sessions that hotswap follows.
            App::ClaudeDesktop => self.done(responder, DoneReason::NothingToDo),
        }
        self.debug(|| {
            let took = self.now().duration_since(started).as_millis();
            format!("{app}: turn {kind} in session {session} ({took} ms)")
        });
    }

    /// Answers a waiting client that its session has nothing to do, and why.
    pub(crate) fn done(&self, responder: Responder, reason: DoneReason) {
        self.answer(responder, Ok::<_, EngineError>(Answer::Done(reason)));
    }

    /// Answers the waiter, if it is a client, that its session has nothing to do, and why.
    pub(super) fn waiter_done(&self, waiter: Waiter, reason: DoneReason) {
        if let Waiter::Client { responder, .. } = waiter {
            self.done(responder, reason);
        }
    }

    /// A Claude Code turn ended. A limit leads to the limit decision; otherwise the early check runs, and a
    /// wake left for the session goes out. A client that doesn't wait is answered at once, and whatever
    /// the turn leads to is left for later turn ends.
    async fn claude_code_turn_ended(&mut self, turn: TurnEnd, responder: Responder) {
        let responder = if turn.waits {
            Some(responder)
        } else {
            self.done(responder, DoneReason::HandedOff);
            None
        };
        let (notes, transcript) = self.read_transcript(&turn).await;
        if !self.is_limit(&turn, notes.limit) {
            let sign = self.near_limit(&turn.session_id, notes.near_limit);
            return match responder {
                Some(responder) => {
                    self.ordinary_turn_end(turn.session_id, responder, transcript, sign)
                        .await;
                }
                // A wake left for the session stays for a turn end whose client can take it.
                None => self.turn_end_check(App::ClaudeCode, sign).await,
            };
        }
        let waiter = match responder {
            Some(responder) => Waiter::Client { responder, transcript },
            None => Waiter::Headless(self.handoff(&turn).await),
        };
        let after = self.limit_hit(&turn.session_id).await;
        self.follow(turn.session_id, waiter, after);
    }

    /// Whether the turn ended at a usage limit: it failed at one, or it ended on a usage-limit note that
    /// wasn't handled before. Either way the note is handled from now on.
    fn is_limit(&mut self, turn: &TurnEnd, note: Option<NoteId>) -> bool {
        let now = self.now();
        match turn.kind {
            // A failed turn is the limit the session's latest note told of.
            TurnKind::UsageLimit => {
                if let Some(note) = note {
                    self.state.handled_notes.insert(note, now);
                }
                true
            }
            TurnKind::Completed => {
                let Some(note) = note.filter(|note| !self.state.handled_notes.contains_key(note)) else {
                    return false;
                };
                self.state.handled_notes.insert(note, now);
                self.debug(|| {
                    format!(
                        "claude-code: session {} ended its turn on a usage-limit note",
                        turn.session_id
                    )
                });
                true
            }
        }
    }

    /// Whether the session was just told its 5-hour window is nearly used, by a note not handled before,
    /// which is handled from now on. The note stays in the transcript for many turns, and each would
    /// otherwise read usage fresh.
    fn near_limit(&mut self, session: &SessionId, note: Option<NoteId>) -> UsageSign {
        let Some(note) = note.filter(|note| !self.state.handled_notes.contains_key(note)) else {
            return UsageSign::Ordinary;
        };
        let now = self.now();
        self.state.handled_notes.insert(note, now);
        self.debug(|| format!("claude-code: session {session} was told it nears its usage limit"));
        UsageSign::NearLimit
    }

    /// A turn that ended normally, for a client that waits: the early check runs, and a wake left for the
    /// session goes out.
    async fn ordinary_turn_end(
        &mut self,
        session: SessionId,
        responder: Responder,
        transcript: Option<TranscriptMark>,
        sign: UsageSign,
    ) {
        let Some(left) = self.state.left_wakes.remove(&session) else {
            // The early check can take a usage read, and its switch wakes nothing, so the client needn't wait.
            self.done(responder, DoneReason::NothingToDo);
            return self.turn_end_check(App::ClaudeCode, sign).await;
        };
        self.turn_end_check(App::ClaudeCode, sign).await;
        if let Err(reason) = self.check_left_wake(&session).await {
            return self.done(responder, reason);
        }
        // A headless session's own wake was left by its failure; the session that started it never failed.
        let failed_on = self
            .state
            .failures
            .get(&session)
            .and_then(|failures| failures.last())
            .map(|failure| FailedOn(failure.account.clone()));
        self.park_wake(HeldWake {
            session,
            responder,
            headless: left.headless,
            failed_on,
            transcript,
        });
    }

    /// The headless session whose limit's wakes are left for later, and the session that started it. The
    /// starting environment can be read only while the process exists, so this runs before the limit
    /// decision, which can take a while.
    async fn handoff(&self, turn: &TurnEnd) -> Handoff {
        let at = self.now();
        Handoff {
            starter: self.starter(turn).await,
            stop: HeadlessStop {
                session_id: turn.session_id.clone(),
                cwd: turn.cwd.clone(),
                at,
            },
        }
    }

    /// A session hit a usage limit: records the failure, reads usage, and applies the decision.
    async fn limit_hit(&mut self, session: &SessionId) -> AfterLimit {
        let app = App::ClaudeCode;
        let active = self.active(app).await;
        let key = active.key().cloned();
        let can_switch = !matches!(active, Active::Unknown(_));
        let failed_at = self.now();
        self.state.failures.entry(session.clone()).or_default().push(Failure {
            account: key.clone(),
            at: failed_at,
        });
        let auto_swap = self.settings.auto_swap(app);
        let targets = self.usage_targets(app);
        let actives = BTreeMap::from([(app, active)]);
        let (reads, check) = if limit::reads_usage(auto_swap, targets.len()) {
            let (reads, check) = self.read_to_switch(app, targets, &actives).await;
            (reads, Some(check))
        } else {
            (Reads::new(), None)
        };
        let candidates = self.candidates(app, &reads);
        let last_switch = self.last_switch(app);
        let failures = self.state.failures.get(session).map_or(&[][..], Vec::as_slice);
        let input = LimitInput {
            auto_swap,
            logins: &candidates,
            active: key.as_ref(),
            can_switch,
            threshold: self.settings.early_switch(),
            last_switch,
            failures,
            settle: self.settings.settle(),
            now: self.now(),
        };
        let decision = limit::decide(&input);
        let label = key
            .as_ref()
            .map_or_else(|| String::from("an unidentified login"), |key| self.label(app, key));
        self.debug(|| {
            let ago = |at: Timestamp| format!("{}s ago", input.now.duration_since(at).as_secs());
            format!(
                "{app}: limit for session {session} on {label}: auto-swap {}, {} saved logins, last switch {}, \
                 {} failures in the last hour",
                if auto_swap { "on" } else { "off" },
                candidates.len(),
                last_switch.map_or_else(|| String::from("never"), ago),
                input.failures.len(),
            )
        });
        self.notify(Notice::LimitHit {
            app,
            session: session.to_owned(),
            account: key.clone(),
            decision: decision.clone(),
        });
        let reason = decision.reason;
        let why = self.limit_reason(app, &reason, &candidates, key.as_ref());
        match decision.outcome {
            Outcome::Stay { wake } => {
                self.log(&format!("{app}: limit hit on {label}, staying: {why}"));
                if wake {
                    AfterLimit::Wake(FailedOn(key))
                } else {
                    AfterLimit::Done(no_wake_reason(&reason))
                }
            }
            Outcome::Switch { to } => {
                let check = self.checked(app, check).await;
                let logged = format!("limit hit, {reason}");
                match self
                    .switch(check, Target::Saved(to), Trigger::UsageLimit, &logged)
                    .await
                {
                    Ok(_) => AfterLimit::Wake(FailedOn(key)),
                    Err(error) => {
                        let error = self.describe(&error);
                        self.log(&format!("{app}: limit hit on {label}, and the switch failed: {error}"));
                        AfterLimit::Done(DoneReason::SwitchFailed)
                    }
                }
            }
            Outcome::Wait { until, first_back } => {
                let now = self.now();
                let tz = self.ports.clock().time_zone();
                self.log(&format!(
                    "{app}: limit hit on {label}, waiting until {}: {why}",
                    format_time(until, now, &tz)
                ));
                let back_at = key
                    .as_ref()
                    .and_then(|key| candidates.iter().find(|login| &login.key == key))
                    .and_then(|login| login.usage?.back_at(now));
                AfterLimit::Wait {
                    until,
                    first_back,
                    hit: LimitHit { account: key, back_at },
                }
            }
        }
    }

    /// The reason a limit's log line gives. A decision that found no other account with room says why for
    /// each.
    fn limit_reason(&self, app: App, reason: &Reason, candidates: &[Candidate], active: Option<&AccountKey>) -> String {
        match reason {
            Reason::EveryAccountOut | Reason::EveryAccountOutTooLong | Reason::FailedTwiceNoOtherRoom => {
                let skipped = self.named_skips(app, candidates, active);
                let tz = self.ports.clock().time_zone();
                format!("{reason}; {}", messages::skip_reasons(&skipped, self.now(), &tz))
            }
            _ => reason.to_string(),
        }
    }

    /// Carries out what a limit led to, for whoever waits on it.
    fn follow(&mut self, session: SessionId, waiter: Waiter, after: AfterLimit) {
        match after {
            AfterLimit::Done(reason) => self.waiter_done(waiter, reason),
            AfterLimit::Wake(failed_on) => self.wake(session, waiter, failed_on),
            AfterLimit::Wait { until, first_back, hit } => {
                self.debug(|| format!("claude-code: session {session} waits until {until}"));
                waiter.progress(Progress::Waiting {
                    until,
                    back_at: first_back,
                });
                self.notify(Notice::SessionWaiting {
                    app: App::ClaudeCode,
                    session: session.clone(),
                    until,
                    back_at: first_back,
                });
                self.timers.add(
                    until,
                    Timer::WaitEnd {
                        session,
                        waiter,
                        hit,
                        until,
                    },
                );
            }
        }
    }

    /// Wakes the session that failed: a client once the settle time has passed, a headless session at
    /// later turn ends.
    pub(super) fn wake(&mut self, session: SessionId, waiter: Waiter, failed_on: FailedOn) {
        match waiter {
            Waiter::Client { responder, transcript } => self.park_wake(HeldWake {
                session,
                responder,
                headless: Vec::new(),
                failed_on: Some(failed_on),
                transcript,
            }),
            Waiter::Headless(handoff) => self.leave_wakes(handoff),
        }
    }

    /// Leaves a wake for the headless session, in case it still runs, and one for the session that
    /// started it, which lists each of its headless sessions once.
    fn leave_wakes(&mut self, Handoff { stop, starter }: Handoff) {
        let now = self.now();
        let session = stop.session_id.clone();
        self.left_wake(&session, now);
        let Some(starter) = starter else {
            return self.log(&format!(
                "claude-code: left a wake for headless session {session}, which no session started"
            ));
        };
        let wake = self.left_wake(&starter, now);
        wake.headless.retain(|left| left.session_id != session);
        wake.headless.push(stop);
        self.log(&format!(
            "claude-code: left wakes for headless session {session} and for session {starter}, which started it"
        ));
    }

    fn left_wake(&mut self, session: &SessionId, now: Timestamp) -> &mut LeftWake {
        let wake = self
            .state
            .left_wakes
            .entry(session.clone())
            .or_insert_with(|| LeftWake {
                left_at: now,
                headless: Vec::new(),
            });
        wake.left_at = now;
        wake
    }

    /// Whether a wake left for the session goes out now, or why it is dropped, which is logged.
    async fn check_left_wake(&mut self, session: &SessionId) -> Result<(), DoneReason> {
        let app = App::ClaudeCode;
        let auto_swap = self.settings.auto_swap(app);
        let active = self.active(app).await;
        let key = active.key().cloned();
        let reads = match &key {
            Some(key) if auto_swap => {
                self.read_usage(vec![(app, key.clone())], &BTreeMap::from([(app, active)]), false)
                    .await
            }
            _ => Reads::new(),
        };
        let candidates = self.candidates(app, &reads);
        let active = key.and_then(|key| candidates.into_iter().find(|login| login.key == key));
        if wait::delivers_left_wake(auto_swap, active.as_ref(), self.now()) {
            return Ok(());
        }
        let (why, reason) = if auto_swap {
            ("the active account has no room", DoneReason::NoAccountWithRoom)
        } else {
            ("auto-swap is off", DoneReason::AutoSwapOff)
        };
        self.log(&format!("{app}: dropped the wake left for session {session}: {why}"));
        Err(reason)
    }

    /// The usage-limit notes in the session's transcript that still apply, and where the transcript ends now,
    /// as the hook's event arrives.
    async fn read_transcript(&self, turn: &TurnEnd) -> (Notes, Option<TranscriptMark>) {
        let Some(path) = turn.transcript_path.as_ref() else {
            return (Notes::default(), None);
        };
        let tail = match self.ports.transcripts().tail(path, transcript::TAIL_BYTES).await {
            Ok(tail) => tail,
            Err(error) => {
                self.log(&format!("{}: couldn't read a transcript: {error}", turn.app));
                return (Notes::default(), None);
            }
        };
        let mark = TranscriptMark {
            path: path.clone(),
            // A transcript that appears later is read from its start.
            end: tail.as_ref().map_or(0, |tail| tail.end),
            event: turn.kind.hook_event(),
        };
        let notes = tail.map(|tail| transcript::notes(&tail.bytes)).unwrap_or_default();
        (notes, Some(mark))
    }

    /// The session that started a headless one, from the headless process's starting environment.
    async fn starter(&self, turn: &TurnEnd) -> Option<SessionId> {
        let pid = turn.app_pid?;
        match self
            .ports
            .processes()
            .starting_env_var(pid, session::hook::SESSION_ID_VAR)
            .await
        {
            Ok(id) => session::hook::starter(id.as_deref(), &turn.session_id),
            Err(error) => {
                self.log(&format!(
                    "claude-code: couldn't find which session started headless session {}: {error}",
                    turn.session_id
                ));
                None
            }
        }
    }

    /// Every saved login of the app, for a usage read.
    pub(super) fn usage_targets(&self, app: App) -> Vec<(App, AccountKey)> {
        self.state
            .logins(app)
            .map(|(saved, _)| (app, saved.account.key.clone()))
            .collect()
    }

    /// The cached usage of the app's saved logins other than the active one, for a check that has read the
    /// active one's and now compares it with the rest to choose a switch's target.
    pub(super) async fn read_others(
        &mut self,
        app: App,
        active: &AccountKey,
        actives: &BTreeMap<App, Active>,
    ) -> (Reads, RunCheck) {
        let others = self
            .usage_targets(app)
            .into_iter()
            .filter(|(_, other)| other != active)
            .collect();
        self.read_to_switch(app, others, actives).await
    }

    /// `check`, or else a new one, for a switch whose choice read no other account's usage.
    pub(super) async fn checked(&self, app: App, check: Option<RunCheck>) -> RunCheck {
        match check {
            Some(check) => check,
            None => self.check_runs(app).await,
        }
    }

    pub(crate) fn last_switch(&self, app: App) -> Option<Timestamp> {
        self.state.app(app).last_switch.map(|switch| switch.at)
    }
}

/// Why a limit that keeps the active account without a wake leaves the session nothing to do.
fn no_wake_reason(reason: &Reason) -> DoneReason {
    match reason {
        Reason::AutoSwapOff => DoneReason::AutoSwapOff,
        Reason::TooFewAccounts => DoneReason::TooFewAccounts,
        Reason::SwitchNotSafe => DoneReason::CannotSwitchSafely,
        Reason::EveryAccountOutTooLong | Reason::FailedTwiceNoOtherRoom => DoneReason::NoAccountWithRoom,
        // These lead to a switch, a wait, or a wake instead.
        Reason::ActiveOut(_)
        | Reason::ActiveSignedOut
        | Reason::ActiveUnknown
        | Reason::EveryAccountOut
        | Reason::StillOnPreviousLogin
        | Reason::FailedTwice
        | Reason::HasRoom => DoneReason::NothingToDo,
    }
}
