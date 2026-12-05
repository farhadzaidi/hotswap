//! A harness that runs the real engine against the fakes, so tests read like the spec's scenarios. Tests
//! speak the API, as every client does.

use std::rc::Rc;

use hotswap_core::model::{AccountName, App};
use hotswap_engine::{Engine, Event, EventReceiver, Responder, Responses};
use hotswap_protocol::accounts::{self as api, AccountEntry, Accounts};
use hotswap_protocol::error::ApiError;
use hotswap_protocol::event::EventEnvelope;
use hotswap_protocol::reply::{DaemonMessage, Outcome, Progress};
use hotswap_protocol::request::{AccountRef, Environment, Request};
use hotswap_protocol::session::{Session, SessionRef, TurnEnded, TurnOutcome};
use hotswap_protocol::settings::SettingsView;
use jiff::SignedDuration;
use tokio::sync::mpsc::error::TryRecvError;

use crate::fakes::FakePorts;
use crate::world::{Action, World};

/// How long before a test begins its accounts were saved: longer than a usage reading is reused.
const SETUP_SETTLES: SignedDuration = SignedDuration::from_secs(20);

/// A request's result, or the API's error for it.
pub type Reply = Result<Outcome, ApiError>;

/// The real engine, the fake world around it, and the events the world's watchers sent.
pub struct Scenario {
    pub world: Rc<World>,
    engine: Engine<FakePorts>,
    events: EventReceiver,
}

impl Default for Scenario {
    fn default() -> Self {
        Self::new()
    }
}

impl Scenario {
    /// An engine in an empty world.
    pub fn new() -> Self {
        Self::start(Rc::new(World::new()))
    }

    /// Starts an engine on `world`, loading what an earlier engine saved there, as a daemon starts.
    ///
    /// # Panics
    ///
    /// Panics when the saved files don't load.
    pub fn start(world: Rc<World>) -> Self {
        let mut engine = match Engine::load(FakePorts::new(&world)) {
            Ok(engine) => engine,
            Err(error) => panic!("the engine didn't load: {error}"),
        };
        let (sender, events) = hotswap_engine::channel();
        world.watchers.borrow_mut().clear();
        world.rollout_watchers.borrow_mut().clear();
        engine.start(&sender);
        Self { world, engine, events }
    }

    /// An engine whose world has these accounts at the app's service, each signed in to and saved in
    /// order, so the last one is active. They were saved a while before the test begins: a new login's usage
    /// is read as it is noticed, and the test starts past the time that reading is reused, with no calls
    /// counted yet.
    pub async fn with_accounts(app: App, handles: &[&str]) -> Self {
        let mut scenario = Self::new();
        for handle in handles {
            scenario.world.add_account(app.service(), handle);
            scenario.sign_in(app, handle).await;
        }
        scenario.advance(SETUP_SETTLES).await;
        scenario.world.forget_usage_calls(app.service());
        scenario
    }

    /// An engine whose world has `work` and `personal` saved for the app, `personal` active.
    pub async fn two(app: App) -> Self {
        Self::with_accounts(app, &["work", "personal"]).await
    }

    /// Whether a log line ends with `message`: the whole message after the line's time.
    pub fn logged_line(&self, message: &str) -> bool {
        self.world.log_lines().iter().any(|line| line.ends_with(message))
    }

    /// Whether a log line contains `text` anywhere.
    pub fn logged_text(&self, text: &str) -> bool {
        self.world.log_lines().iter().any(|line| line.contains(text))
    }

    /// How many log lines contain `text`.
    pub fn log_count(&self, text: &str) -> usize {
        self.world.log_lines().iter().filter(|line| line.contains(text)).count()
    }

    /// How many times the engine wrote a login into the app: one per switch.
    pub fn switches(&self, app: App) -> usize {
        self.world
            .actions()
            .iter()
            .filter(|action| **action == Action::WroteLogin(app))
            .count()
    }

    /// Stops the engine and starts a new one on the same world, as a daemon restart does.
    #[must_use]
    pub fn restart(self) -> Self {
        Self::start(self.world)
    }

    pub fn engine(&self) -> &Engine<FakePorts> {
        &self.engine
    }

    /// Sends a request and returns its result or error. While it waits on a task or a timer, the task
    /// runs to its end, or time passes to the timer.
    ///
    /// # Panics
    ///
    /// Panics when the engine drops the responder, or leaves it unanswered with nothing to wait for.
    ///
    /// # Errors
    ///
    /// Returns the API's error when the engine refuses or fails the request.
    pub async fn request(&mut self, request: Request) -> Reply {
        let mut pending = self.start_request(request).await;
        self.run_to_answer(&mut pending).await
    }

    /// Reports a turn end as a host does and runs it to its verdict, keeping the progress that came before
    /// it. Time passes while the verdict waits.
    ///
    /// # Panics
    ///
    /// Panics when the engine answers with an error, or not at all.
    pub async fn report(&mut self, turn: TurnEnded) -> Reported {
        let mut pending = self.start_request(Request::SessionTurnEnded(turn)).await;
        match self.run_to_answer(&mut pending).await {
            Ok(verdict) => Reported {
                progress: pending.progress,
                verdict,
            },
            Err(error) => panic!("expected a verdict, got {error:?}"),
        }
    }

    /// Runs the engine until the request is answered: a task to its end, or time to the next timer.
    async fn run_to_answer(&mut self, pending: &mut PendingRequest) -> Reply {
        loop {
            if let Some(reply) = pending.answer() {
                return reply;
            }
            if self.engine.has_tasks() {
                self.engine.finish_task().await;
                continue;
            }
            let Some(at) = self.engine.next_timer() else {
                panic!("the request has no answer and nothing to wait for");
            };
            self.world.set_now(at);
            self.engine.fire_due_timers().await;
        }
    }

    /// Sends a request and returns at once, so time can pass and other events can happen while its answer
    /// waits.
    pub async fn start_request(&mut self, request: Request) -> PendingRequest {
        let (responder, messages) = Responder::new();
        self.engine.handle(Event::Request { request, responder }).await;
        PendingRequest::new(messages)
    }

    /// Subscribes to events, as a host does, for the apps named or every app, with the client's
    /// environment.
    ///
    /// # Panics
    ///
    /// Panics when the engine doesn't answer with a subscription at once.
    pub async fn subscribe(&mut self, apps: Option<&[App]>, environment: Option<Environment>) -> Subscription {
        let request = Request::EventsSubscribe {
            apps: apps.map(|apps| apps.iter().map(|&app| app.into()).collect()),
            environment,
        };
        let (responder, mut messages) = Responder::new();
        self.engine.handle(Event::Request { request, responder }).await;
        match messages.try_recv() {
            Ok(DaemonMessage::Result {
                result:
                    Outcome::Subscribed {
                        run_id,
                        settings,
                        accounts,
                    },
            }) => Subscription {
                run_id,
                settings,
                accounts,
                messages,
            },
            other => panic!("expected a subscription, got {other:?}"),
        }
    }

    /// Holds a session, as a host that runs it does, for as long as the hold lives.
    ///
    /// # Panics
    ///
    /// Panics when the engine doesn't answer `session_held` at once.
    pub async fn hold(&mut self, app: App, session: &str) -> Hold {
        let request = Request::SessionHold {
            app: app.into(),
            session: SessionRef { id: session.to_owned() },
        };
        let (responder, mut messages) = Responder::new();
        self.engine.handle(Event::Request { request, responder }).await;
        match messages.try_recv() {
            Ok(DaemonMessage::Result {
                result: Outcome::SessionHeld { .. },
            }) => Hold { messages },
            other => panic!("expected the session held, got {other:?}"),
        }
    }

    /// Closes the hold's connection, as a host does when its session ends, and lets the engine notice at once,
    /// as the daemon's loop does.
    pub async fn release(&mut self, hold: Hold) {
        drop(hold);
        self.engine.finish_closed_hold().await;
    }

    /// Lets time pass, running the timers that fall due on the way, in order. A task that runs meanwhile
    /// runs to its end first; its waits move the clock themselves.
    pub async fn advance(&mut self, by: SignedDuration) {
        let until = self.world.now() + by;
        loop {
            if self.engine.has_tasks() {
                self.engine.finish_task().await;
            } else if let Some(at) = self.engine.next_timer().filter(|&at| at <= until) {
                self.world.set_now(at);
                self.engine.fire_due_timers().await;
            } else {
                break;
            }
        }
        self.world.set_now(until);
    }

    /// The app's login file changes; the watcher reports it, and the change settles.
    pub async fn login_file_changed(&mut self, app: App) {
        self.world.touch_login_file(app);
        self.watchers_report().await;
        self.advance(SignedDuration::from_secs(1)).await;
    }

    /// The engine handles what the watchers reported since they last did, such as a written rollout.
    pub async fn watchers_report(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.engine.handle(event).await;
        }
    }

    /// The app signs in to the account by itself, and hotswap notices: through the watcher, or for the
    /// desktop app, which has none, through a list.
    pub async fn sign_in(&mut self, app: App, handle: &str) {
        self.world.sign_in(app, handle);
        if app.login_is_watched() {
            self.login_file_changed(app).await;
        } else {
            self.list(Some(app)).await;
        }
    }

    /// `use`, run to its answer.
    /// # Errors
    ///
    /// Returns the API's error when the engine refuses or fails the request.
    pub async fn use_account(&mut self, app: App, account: &str) -> Reply {
        self.request(use_request(app, account)).await
    }

    /// `next`, run to its answer.
    ///
    /// # Errors
    ///
    /// Returns the API's error when the engine refuses or fails the request.
    pub async fn next(&mut self, app: App) -> Reply {
        self.request(Request::AccountsNext {
            app: app.into(),
            environment: None,
        })
        .await
    }

    /// Reports a turn end and runs it to its verdict, letting time pass while the verdict waits, as its
    /// client would.
    pub async fn hook(&mut self, turn: TurnEnded) -> Verdict {
        Verdict::from(self.request(Request::SessionTurnEnded(turn)).await)
    }

    /// Reports a turn end and returns at once, so time can pass and other events can happen while its
    /// verdict waits.
    pub async fn start_hook(&mut self, turn: TurnEnded) -> PendingHook {
        PendingHook(self.start_request(Request::SessionTurnEnded(turn)).await)
    }

    /// Starts a sign-in, as `hotswap <app> login` does first.
    ///
    /// # Errors
    ///
    /// Returns the API's error when the engine refuses or fails the request.
    pub async fn start_sign_in(&mut self, app: App) -> Reply {
        self.request(Request::SignInBegin {
            app: app.into(),
            environment: None,
        })
        .await
    }

    /// Finishes the sign-in, as `hotswap <app> login` does once the app's sign-in has run.
    ///
    /// # Errors
    ///
    /// Returns the API's error when the engine refuses or fails the request.
    pub async fn finish_sign_in(&mut self, sign_in: &str) -> Reply {
        self.request(Request::SignInFinish {
            sign_in: sign_in.to_owned(),
        })
        .await
    }

    /// Cancels the sign-in, as `hotswap <app> login` does when the app's sign-in fails.
    ///
    /// # Errors
    ///
    /// Returns the API's error when the engine refuses or fails the request.
    pub async fn cancel_sign_in(&mut self, sign_in: &str) -> Reply {
        self.request(Request::SignInCancel {
            sign_in: sign_in.to_owned(),
        })
        .await
    }

    /// The accounts snapshot `hotswap list` draws: usage read for one app or all of them.
    ///
    /// # Panics
    ///
    /// Panics when the list fails.
    pub async fn list(&mut self, app: Option<App>) -> Accounts {
        let list = Request::AccountsList {
            apps: app.map(|app| vec![app.into()]),
            refresh: true,
            environment: None,
        };
        match self.request(list).await {
            Ok(Outcome::Accounts { accounts }) => accounts,
            other => panic!("expected the accounts, got {other:?}"),
        }
    }
}

/// The app's entry for the account in a snapshot.
///
/// # Panics
///
/// Panics when the snapshot has no such entry.
pub fn entry<'a>(accounts: &'a Accounts, app: App, account: &str) -> &'a AccountEntry {
    accounts
        .apps
        .iter()
        .filter(|entry| entry.app == api::App::from(app))
        .flat_map(|entry| &entry.accounts)
        .find(|entry| entry.name == account)
        .unwrap_or_else(|| panic!("the snapshot has no {app} account {account}"))
}

/// `use`, naming the account by its name.
pub fn use_request(app: App, account: &str) -> Request {
    Request::AccountsUse {
        app: app.into(),
        account: by_name(account),
        environment: None,
    }
}

/// An account named by its name.
pub fn by_name(account: &str) -> AccountRef {
    AccountRef::Name(account.to_owned())
}

/// The environment of a client in which these variables are set.
pub fn environment(set_variables: &[&str]) -> Option<Environment> {
    Some(Environment {
        set_variables: set_variables.iter().map(|&name| name.to_owned()).collect(),
    })
}

/// What a hook client does with the daemon's verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Exits 0.
    Done,
    /// Writes the message to standard error and exits 2, which wakes the session.
    Wake(String),
    /// The connection closed without a verdict, as when the daemon stops; the client exits 0.
    Closed,
}

impl From<Reply> for Verdict {
    fn from(reply: Reply) -> Self {
        match reply {
            Ok(Outcome::Done { .. }) => Verdict::Done,
            Ok(Outcome::Continue { message, .. }) => Verdict::Wake(message),
            other => panic!("expected a verdict, got {other:?}"),
        }
    }
}

/// What a host receives for a turn end: the progress, in order, then the verdict.
#[derive(Debug, Clone, PartialEq)]
pub struct Reported {
    pub progress: Vec<Progress>,
    pub verdict: Outcome,
}

/// A client waiting for its answer. Dropping it closes its connection, as when the command is stopped.
pub struct PendingRequest {
    messages: Responses,
    progress: Vec<Progress>,
    /// The result or error, once it has come and until it is asked for.
    answer: Option<Reply>,
    /// The engine dropped the responder without an answer, as when the daemon stops.
    closed: bool,
}

impl PendingRequest {
    fn new(messages: Responses) -> Self {
        Self {
            messages,
            progress: Vec::new(),
            answer: None,
            closed: false,
        }
    }

    /// The result or error, if it has come.
    ///
    /// # Panics
    ///
    /// Panics when the engine dropped the responder without an answer.
    pub fn answer(&mut self) -> Option<Reply> {
        self.receive();
        let answer = self.answer.take();
        assert!(
            answer.is_some() || !self.closed,
            "the engine dropped the responder without an answer"
        );
        answer
    }

    /// The progress that has come so far, in order.
    pub fn progress(&mut self) -> &[Progress] {
        self.receive();
        &self.progress
    }

    /// Reads what has arrived: progress, then the answer or the end.
    fn receive(&mut self) {
        while self.answer.is_none() && !self.closed {
            match self.messages.try_recv() {
                Ok(DaemonMessage::Result { result }) => self.answer = Some(Ok(result)),
                Ok(DaemonMessage::Error { error }) => self.answer = Some(Err(error)),
                Ok(DaemonMessage::Progress { progress }) => self.progress.push(progress),
                Ok(_) => {}
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.closed = true,
            }
        }
    }
}

/// A client that follows events: the snapshot it started from, then the events as they come. Dropping it
/// closes its connection.
pub struct Subscription {
    pub run_id: String,
    pub settings: SettingsView,
    pub accounts: Accounts,
    messages: Responses,
}

impl Subscription {
    /// The events that came since the last call, in order.
    ///
    /// # Panics
    ///
    /// Panics on a message that isn't an event.
    pub fn events(&mut self) -> Vec<EventEnvelope> {
        let mut events = Vec::new();
        while let Ok(message) = self.messages.try_recv() {
            match message {
                DaemonMessage::Event(envelope) => events.push(envelope),
                other => panic!("expected an event, got {other:?}"),
            }
        }
        events
    }

    /// Whether the daemon ended the subscription. What it queued before stays to be read.
    pub fn ended(&self) -> bool {
        self.messages.is_closed()
    }

    /// How many messages wait unread.
    pub fn unread(&self) -> usize {
        self.messages.len()
    }
}

/// A client holding a session it runs. Dropping it closes its connection, which ends the hold.
pub struct Hold {
    messages: Responses,
}

impl Hold {
    /// Whether the daemon closed the connection.
    pub fn ended(&self) -> bool {
        self.messages.is_closed()
    }

    /// How many messages came after `session_held`.
    pub fn unread(&self) -> usize {
        self.messages.len()
    }
}

/// A client waiting for its session's verdict. Dropping it closes its connection, as when its session
/// ends.
pub struct PendingHook(PendingRequest);

impl PendingHook {
    /// The verdict, if it has come.
    pub fn verdict(&mut self) -> Option<Verdict> {
        self.0.receive();
        match self.0.answer.take() {
            Some(reply) => Some(Verdict::from(reply)),
            None => self.0.closed.then_some(Verdict::Closed),
        }
    }

    /// The progress that has come so far, in order.
    pub fn progress(&mut self) -> &[Progress] {
        self.0.progress()
    }
}

/// A Claude Code turn that failed at a usage limit, in an interactive session.
pub fn stop_failure(session: &str) -> TurnEnded {
    turn_end(TurnOutcome::UsageLimit, session)
}

/// A Claude Code turn that ended, in an interactive session.
pub fn stop(session: &str) -> TurnEnded {
    turn_end(TurnOutcome::Completed, session)
}

/// The same turn end from a headless session, whose Claude Code process is `pid`. As the hook client does,
/// a failure there doesn't wait for its verdict, which couldn't wake the session.
pub fn headless(turn: TurnEnded, pid: u32) -> TurnEnded {
    TurnEnded {
        waits: turn.outcome == TurnOutcome::Completed,
        app_pid: Some(pid),
        ..turn
    }
}

/// A Codex turn that ended in the thread, with its rollout as the transcript. Its hook doesn't wait: a
/// switch may quit the app that ran it.
pub fn codex_stop(thread: &str) -> TurnEnded {
    let turn = turn_end(TurnOutcome::Completed, thread);
    TurnEnded {
        app: App::Codex.into(),
        waits: false,
        session: Session {
            transcript_path: Some(World::rollout_path(thread).display().to_string()),
            ..turn.session
        },
        ..turn
    }
}

fn turn_end(outcome: TurnOutcome, session: &str) -> TurnEnded {
    TurnEnded {
        app: App::ClaudeCode.into(),
        session: Session {
            id: session.to_owned(),
            transcript_path: Some(World::transcript_path(session).display().to_string()),
            cwd: Some(format!("/src/{session}")),
        },
        outcome,
        waits: true,
        app_pid: None,
        environment: None,
        remote: false,
    }
}

/// An account name.
///
/// # Panics
///
/// Panics on a name a test shouldn't use.
pub fn name(name: &str) -> AccountName {
    match AccountName::new(name) {
        Ok(name) => name,
        Err(error) => panic!("{error}"),
    }
}
