//! The engine: state, the event loop, and saving.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;

use hotswap_core::model::{AccountKey, AccountName, App};
use hotswap_core::output::messages;
use hotswap_core::paths::STATE_FILE;
use hotswap_core::refusal::Refusal;
use hotswap_core::service::CallError;
use hotswap_core::settings::Settings;
use hotswap_core::time::shift;
use hotswap_protocol::request::Request;
use jiff::{SignedDuration, Timestamp};
use thiserror::Error;
use tokio::sync::mpsc;

use crate::accounts::listing::Look;
use crate::accounts::signin::SignIns;
use crate::api::{Holds, Responder, Subscriptions};
use crate::login::LoginError;
use crate::ports::{Clock, LoginSlot, PortError, Ports, SignInHomes, Store, StoreFile, Transcripts, Watcher};
use crate::state::{self, LoadError, State};
use crate::stop::{self, Stops, step_within};
use crate::timers::{Timer, Timers};

/// Several writes to a login file within this long are handled once.
const LOGIN_CHANGE_SETTLE: SignedDuration = SignedDuration::from_secs(1);

/// Sends events to the engine's loop. Watchers and connection handlers each hold a clone.
pub type EventSender = mpsc::UnboundedSender<Event>;
pub type EventReceiver = mpsc::UnboundedReceiver<Event>;

/// A channel for the engine's loop.
pub fn channel() -> (EventSender, EventReceiver) {
    mpsc::unbounded_channel()
}

/// Something that happened outside the engine.
#[derive(Debug)]
pub enum Event {
    /// A request from a client, with where its messages go.
    Request { request: Request, responder: Responder },
    /// A file holding the app's login changed.
    LoginChanged(App),
    /// Codex wrote to these files in its rollouts folder.
    RolloutsWritten(Vec<PathBuf>),
    /// Claude Code wrote to these transcripts of sessions whose wakes the engine holds.
    TranscriptsWritten(Vec<PathBuf>),
}

/// Why a request failed inside the engine. It has no `Display`: a refusal's message holds local times,
/// which only the engine's clock can write, so [`Engine::describe`] writes every error's text.
#[derive(Debug)]
pub(crate) enum EngineError {
    /// Something the user can act on.
    Refused(Refusal),
    /// Something went wrong inside hotswap; the log gets the cause, and the client a short message.
    Failed(Failure),
}

#[derive(Debug, Error)]
pub(crate) enum Failure {
    #[error("couldn't {what}: {source}")]
    Port {
        what: &'static str,
        #[source]
        source: PortError,
    },
    #[error("couldn't {what}: {source}")]
    Login {
        what: &'static str,
        #[source]
        source: LoginError,
    },
    #[error("couldn't {what}: {source}")]
    Call {
        what: &'static str,
        #[source]
        source: CallError,
    },
    /// Something the state names is gone, such as a saved login missing from the vault.
    #[error("couldn't {what}: it is missing")]
    Missing { what: &'static str },
}

impl Failure {
    /// What the engine was doing, for the client's message.
    pub(crate) fn what(&self) -> &'static str {
        match self {
            Failure::Port { what, .. }
            | Failure::Login { what, .. }
            | Failure::Call { what, .. }
            | Failure::Missing { what } => what,
        }
    }
}

impl From<Refusal> for EngineError {
    fn from(refusal: Refusal) -> Self {
        EngineError::Refused(refusal)
    }
}

impl EngineError {
    pub(crate) fn port(what: &'static str) -> impl FnOnce(PortError) -> Self {
        move |source| EngineError::Failed(Failure::Port { what, source })
    }

    pub(crate) fn login(what: &'static str) -> impl FnOnce(LoginError) -> Self {
        move |source| EngineError::Failed(Failure::Login { what, source })
    }

    pub(crate) fn call(what: &'static str) -> impl FnOnce(CallError) -> Self {
        move |source| EngineError::Failed(Failure::Call { what, source })
    }

    pub(crate) fn missing(what: &'static str) -> Self {
        EngineError::Failed(Failure::Missing { what })
    }
}

/// The daemon's state and the ports it reaches the outside world through. It handles one event at a
/// time, so nothing else touches the state while a handler awaits a port, and switches never overlap.
pub struct Engine<P: Ports> {
    /// Shared with the loop, which reads the clock while a step changes the engine.
    pub(crate) ports: Rc<P>,
    pub(crate) state: State,
    pub(crate) settings: Settings,
    pub(crate) timers: Timers,
    /// What each file last held on disk, so unchanged state isn't written again.
    written: BTreeMap<StoreFile, Vec<u8>>,
    /// The sign-ins under way. They aren't saved, because a restart ends every sign-in.
    pub(crate) sign_ins: SignIns,
    /// What the engine last saw of each app, which entries are built from.
    pub(crate) looks: BTreeMap<App, Look>,
    /// The clients that follow events.
    pub(crate) subscriptions: Subscriptions,
    /// The sessions clients hold, which the engine leaves to them. Not saved: a hold lasts as long as its
    /// connection.
    pub(crate) holds: Holds,
    /// Names this run of the engine, so a client can tell when the daemon restarted.
    pub(crate) run_id: String,
    /// Set by a shutdown request; the loop ends once that request is answered.
    pub(crate) stopping: bool,
    /// Where the watches the engine starts while it runs report, once it has started.
    events: Option<EventSender>,
    /// The transcripts watched now, of the sessions whose wakes the engine holds, or `None` after the
    /// watcher failed, which may leave some of a set watched.
    watched_transcripts: Option<Vec<PathBuf>>,
    /// When the engine last tried to renew each saved login before it expires. Not saved: after a restart a
    /// login only comes due again sooner.
    pub(crate) renewals_tried: BTreeMap<AccountKey, Timestamp>,
    /// The files named like Codex rollouts whose thread neither their name nor their first line says, seen
    /// since the daemon started. Not saved: each is logged once per run.
    pub(crate) threadless_rollouts: BTreeSet<PathBuf>,
}

impl<P: Ports> Engine<P> {
    /// Loads settings and state through the store.
    ///
    /// # Errors
    ///
    /// Returns an error when a file can't be read, is malformed, or is from a newer hotswap.
    pub fn load(ports: P) -> Result<Self, LoadError> {
        let settings = state::load_settings(ports.store())?;
        Self::load_with(ports, settings)
    }

    /// Loads state through the store, with settings already loaded, so ports built from those settings
    /// and the engine never disagree about them.
    ///
    /// # Errors
    ///
    /// Returns an error when `state.json` can't be read, is malformed, or is from a newer hotswap.
    pub fn load_with(ports: P, settings: Settings) -> Result<Self, LoadError> {
        let saved_state = ports.store().load(StoreFile::State).map_err(|source| LoadError::Read {
            file: STATE_FILE,
            source,
        })?;
        let state = match &saved_state {
            Some(bytes) => state::decode_state(bytes)?,
            None => State::default(),
        };
        // The start time names the run: one daemon runs per home, and no two start in the same nanosecond.
        let run_id = format!("{:016x}", ports.clock().now().as_nanosecond().rem_euclid(1 << 64));
        let mut engine = Self {
            ports: Rc::new(ports),
            state,
            settings,
            timers: Timers::default(),
            written: BTreeMap::new(),
            sign_ins: SignIns::default(),
            looks: BTreeMap::new(),
            subscriptions: Subscriptions::default(),
            holds: Holds::default(),
            run_id,
            stopping: false,
            events: None,
            watched_transcripts: Some(Vec::new()),
            renewals_tried: BTreeMap::new(),
            threadless_rollouts: BTreeSet::new(),
        };
        // A state.json from an older hotswap differs from what this build would write, so the first save
        // brings it up to date.
        if let Some(bytes) = saved_state.or_else(|| state::encode_state(&engine.state).ok()) {
            engine.written.insert(StoreFile::State, bytes);
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&engine.settings) {
            engine.written.insert(StoreFile::Settings, bytes);
        }
        Ok(engine)
    }

    /// What the engine remembers now, as it would save it. Read-only: only the engine's handlers change it.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// The settings the engine loaded, with any change a command made since.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The ID of this run, which changes each time the daemon starts.
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Readies the engine to run: removes the sign-in folders an earlier run left, since a restart ends
    /// every sign-in, and starts watching the login files of the apps whose logins are watched, and Codex's
    /// rollouts, where a turn that failed at a usage limit leaves its only sign. Once the loop runs, it
    /// brings Claude Code's approved session moves up to the saved accounts; `install` restarts the daemon
    /// for that too.
    pub fn start(&mut self, events: &EventSender) {
        self.timers.add(self.now(), Timer::ApproveSessionMoves);
        if let Err(error) = self.ports.sign_in_homes().remove_all() {
            self.log(&format!(
                "couldn't remove the sign-in folders left from before: {error}"
            ));
        }
        for app in App::ALL.into_iter().filter(|app| app.login_is_watched()) {
            let files = self.ports.login_slot(app).watched_files();
            if let Err(error) = self.ports.watcher().watch(app, &files, events.clone()) {
                self.log(&format!("{app}: couldn't watch the login files: {error}"));
            }
        }
        let rollouts = self.ports.transcripts().codex_rollouts();
        if let Err(error) = self.ports.watcher().watch_rollouts(&rollouts, events.clone()) {
            self.log(&format!("codex: couldn't watch the rollouts: {error}"));
        }
        self.events = Some(events.clone());
    }

    /// Handles events, timers, and the ends of holds until a stop, or until every sender is gone. Its steps
    /// are public too (`handle`, `next_timer`, `fire_due_timers`, and `finish_closed_hold`), so a caller with
    /// a clock of its own can drive the loop one step at a time.
    ///
    /// A stop from `stops` doesn't wait its turn behind queued events. The step under way, and the events
    /// queued before the stop, get [`hotswap_core::stop::STEP_GRACE`] between them; a step still waiting
    /// then, such as on a password-store read that never returns, is left unfinished and logged, and the
    /// daemon stops without saving what it had half done.
    pub async fn run(mut self, mut events: EventReceiver, mut stops: Stops) {
        let ports = Rc::clone(&self.ports);
        let clock = ports.clock();
        let mut stopping: Option<Timestamp> = None;
        while !self.stopping {
            let step = if let Some(by) = stopping {
                // Only what is queued is handled, while the stop's time lasts.
                if clock.now() >= by {
                    break;
                }
                match events.try_recv() {
                    Ok(event) => Step::Event(event),
                    Err(_) => break,
                }
            } else {
                let next_timer = self.next_timer();
                tokio::select! {
                    biased;
                    Some(()) = stops.next() => {
                        stopping = Some(stop::deadline(clock.now()));
                        self.log("stopping");
                        continue;
                    }
                    event = events.recv() => match event {
                        Some(event) => Step::Event(event),
                        None => break,
                    },
                    () = self.holds.closing() => Step::HoldsClosed,
                    () = sleep_until(clock, next_timer) => Step::Timers,
                }
            };
            let what = step.name();
            let asked_during = stopping.is_none();
            if !step_within(self.step(step), &mut stops, clock, &mut stopping).await {
                self.log(&format!(
                    "stopping without finishing {what}, which didn't end within {} seconds of the stop",
                    hotswap_core::stop::STEP_GRACE.as_secs()
                ));
                // The step was dropped part way, so what it changed isn't saved.
                self.stop();
                return stops.answer_queued();
            }
            if asked_during && stopping.is_some() {
                self.log(&format!("stopping once {what} finished"));
            }
        }
        self.stop();
        self.end_step();
        stops.answer_queued();
    }

    /// Runs one step of the loop.
    async fn step(&mut self, step: Step) {
        match step {
            Step::Event(event) => self.handle(event).await,
            Step::HoldsClosed => self.end_closed_holds(),
            Step::Timers => self.fire_due_timers().await,
        }
    }

    /// Handles one event, then saves what changed and tells the subscribers.
    pub async fn handle(&mut self, event: Event) {
        self.state.expire(self.now());
        match event {
            Event::Request { request, responder } => self.request(request, responder).await,
            Event::LoginChanged(app) => self.login_changed(app),
            Event::RolloutsWritten(files) => self.codex_rollouts_written(&files).await,
            Event::TranscriptsWritten(files) => self.transcripts_written(&files).await,
        }
        self.end_step();
    }

    /// When the next timer is due.
    pub fn next_timer(&self) -> Option<Timestamp> {
        self.timers.next_at()
    }

    /// Runs every timer that is due, then saves what changed and tells the subscribers.
    pub async fn fire_due_timers(&mut self) {
        self.state.expire(self.now());
        while let Some(timer) = self.timers.pop_due(self.ports.clock().now()) {
            match timer {
                Timer::LoginChanged(app) => self.capture_change(app).await,
                Timer::ConfirmSignIn {
                    app,
                    tries_left,
                    responder,
                } => self.confirm_sign_in(app, tries_left, responder).await,
                Timer::SignInExpires { sign_in } => self.sign_in_expired(&sign_in),
                Timer::Wake(wake) => self.deliver_wake(wake).await,
                Timer::WaitEnd {
                    session,
                    waiter,
                    hit,
                    until,
                } => self.end_wait(session, waiter, hit, until).await,
                Timer::ContinueThread { thread } => self.continue_thread(thread).await,
                Timer::ApproveSessionMoves => self.approve_session_moves().await,
                Timer::RenewOutgoing { key } => self.renew_outgoing(key).await,
                Timer::RenewLogins => self.renew_due_logins().await,
                Timer::AccountBack => self.account_back().await,
                Timer::FreshReading { app, key } => self.check_fresh_reading(app, &key).await,
                // Publishing at the end of the step sends what changed.
                Timer::EntriesChange => {}
            }
        }
        self.end_step();
    }

    /// Ends the loop once the request at hand is answered. No sign-in outlives the daemon, so each ends now,
    /// and its folder goes now rather than at the next start. Each subscriber hears that the daemon stops, and
    /// each hold's connection closes.
    pub(crate) fn stop(&mut self) {
        self.stopping = true;
        self.end_sign_ins();
        self.end_subscriptions();
        self.end_holds();
    }

    /// Watches the transcripts of the wakes the step left held, sets the timers that follow the state, saves
    /// what the step changed, then sends the subscribers its events.
    fn end_step(&mut self) {
        self.watch_held_transcripts();
        self.set_renewal_timer();
        self.set_account_back_timer();
        self.persist();
        self.publish();
    }

    /// Watches the transcripts of the sessions whose wakes are held, and no others, so a session that notices
    /// the switch wakes at once (`autoswap::wake`). The watcher hears of the set only when it changed, and
    /// again after a step where it couldn't take it, even when the set is then empty, since a failed call
    /// may have left part of it watched.
    fn watch_held_transcripts(&mut self) {
        let Some(events) = &self.events else {
            return;
        };
        let held: BTreeSet<&PathBuf> = self
            .timers
            .held_wakes()
            .filter_map(|wake| wake.transcript.as_ref().map(|mark| &mark.path))
            .collect();
        let held: Vec<PathBuf> = held.into_iter().cloned().collect();
        if self.watched_transcripts.as_ref() == Some(&held) {
            return;
        }
        self.watched_transcripts = match self.ports.watcher().watch_transcripts(&held, events.clone()) {
            Ok(()) => Some(held),
            Err(error) => {
                self.log(&format!(
                    "claude-code: couldn't watch the transcripts of held wakes: {error}"
                ));
                None
            }
        };
    }

    /// Waits for a burst of writes to settle before reading the login, so it is read once.
    fn login_changed(&mut self, app: App) {
        if !self
            .timers
            .any(|timer| matches!(timer, Timer::LoginChanged(pending) if *pending == app))
        {
            let at = shift(self.ports.clock().now(), LOGIN_CHANGE_SETTLE);
            self.timers.add(at, Timer::LoginChanged(app));
        }
    }

    pub(crate) fn now(&self) -> Timestamp {
        self.ports.clock().now()
    }

    pub(crate) fn name(&self, app: App, key: &AccountKey) -> Option<AccountName> {
        self.state
            .account(app.service(), key)
            .map(|saved| saved.account.name.clone())
    }

    /// The account's name for the log, or its key when it has none yet.
    pub(crate) fn label(&self, app: App, key: &AccountKey) -> String {
        self.name(app, key)
            .map_or_else(|| key.to_string(), |name| name.to_string())
    }

    /// What went wrong, for the log.
    pub(crate) fn describe(&self, error: &EngineError) -> String {
        match error {
            EngineError::Refused(refusal) => self.refusal_message(refusal),
            EngineError::Failed(failure) => failure.to_string(),
        }
    }

    pub(crate) fn refusal_message(&self, refusal: &Refusal) -> String {
        messages::refusal(refusal, self.now(), &self.ports.clock().time_zone())
    }

    /// Drops expired records and writes the files whose contents changed. Records are dropped before each
    /// event too, so none counts past its time even when nothing happened for a while.
    fn persist(&mut self) {
        self.state.expire(self.ports.clock().now());
        for file in [StoreFile::State, StoreFile::Settings] {
            if let Err(error) = self.save(file) {
                self.log(&self.describe(&error));
            }
        }
    }

    /// Writes the file when its contents changed. A handler whose answer says a change was made saves it
    /// first, so a change the store refused isn't reported as made.
    pub(crate) fn save(&mut self, file: StoreFile) -> Result<(), EngineError> {
        let (contents, what) = match file {
            StoreFile::State => (state::encode_state(&self.state), "save the state"),
            StoreFile::Settings => (serde_json::to_vec_pretty(&self.settings), "save the settings"),
        };
        let contents = contents.map_err(|error| EngineError::port(what)(PortError::new(error.to_string())))?;
        if self.written.get(&file) == Some(&contents) {
            return Ok(());
        }
        self.ports
            .store()
            .save(file, &contents)
            .map_err(EngineError::port(what))?;
        self.written.insert(file, contents);
        Ok(())
    }

    /// Writes a line to the log.
    pub(crate) fn log(&self, message: &str) {
        self.write_log("", message);
    }

    /// Writes a line to the log when detailed logging is on. The message is built only then.
    pub(crate) fn debug(&self, message: impl FnOnce() -> String) {
        if self.settings.debug.log {
            self.write_log("debug ", &message());
        }
    }

    fn write_log(&self, tag: &str, message: &str) {
        // A log that can't be written has nowhere to report it, and no decision depends on the log.
        let _ = self
            .ports
            .store()
            .append_log(&log_line(self.ports.clock(), &format!("{tag}{message}")));
    }
}

/// A line for `hotswap.log`: the local time, then the message.
pub fn log_line(clock: &impl Clock, message: &str) -> String {
    let stamp = clock.now().to_zoned(clock.time_zone()).strftime("%Y-%m-%d %H:%M:%S");
    format!("{stamp} {message}")
}

/// One step of the loop: an event, the end of a hold, or the timers that are due.
enum Step {
    Event(Event),
    HoldsClosed,
    Timers,
}

impl Step {
    /// What the step is, for the log.
    fn name(&self) -> String {
        match self {
            Step::Event(Event::Request { request, .. }) => request.kind().to_owned(),
            Step::Event(Event::LoginChanged(app)) => format!("reading {app}'s changed login"),
            Step::Event(Event::RolloutsWritten(_)) => String::from("reading Codex's rollouts"),
            Step::Event(Event::TranscriptsWritten(_)) => String::from("reading the transcripts of held wakes"),
            Step::HoldsClosed => String::from("the holds whose clients went away"),
            Step::Timers => String::from("the timers due"),
        }
    }
}

pub(crate) async fn sleep_until(clock: &impl Clock, at: Option<Timestamp>) {
    match at {
        Some(at) => clock.sleep_until(at).await,
        None => std::future::pending().await,
    }
}
