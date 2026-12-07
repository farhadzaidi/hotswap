//! The API's boundary. Requests arrive here as the contract's messages; this module checks them, judges
//! the app's setup, resolves accounts to keys, and calls the handlers, which work in the engine's own
//! types. Their answers go back through here, built into the contract's values, and so do the events that
//! subscribers get after each step. This is the only part of the engine that sees a message.

mod errors;
mod events;
mod holds;
mod remote;
mod results;
mod snapshot;

use std::collections::BTreeSet;
use std::path::PathBuf;

use hotswap_core::installed::Reach;
use hotswap_core::model::{AccountKey, AccountName, App};
use hotswap_core::refusal::Refusal;
use hotswap_core::remote::attach::TerminalKey;
use hotswap_core::session;
use hotswap_core::settings::EarlySwitch;
use hotswap_core::usage::resets::{Kind, Which};
use hotswap_protocol::accounts as api;
use hotswap_protocol::reply::{self as api_reply, DaemonMessage, Outcome};
use hotswap_protocol::request::{AccountRef, Environment, Request};
use hotswap_protocol::session::{TurnEnded, TurnOutcome};
use hotswap_protocol::settings::{self as api_settings, AutoSwapSetting};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

pub(crate) use self::errors::Rejection;
pub(crate) use self::events::Subscriptions;
pub(crate) use self::holds::Holds;
use crate::accounts::reset::reset_app;
use crate::answer::RemoteAnswer;
use crate::answer::{Answer, Progress, Used};
use crate::autoswap::hook::{TurnEnd, TurnKind};
use crate::engine::Engine;
use crate::ports::Ports;
use crate::remote::{AccountRequest, Waiter};

/// How many messages can wait for one client. A unary request never comes near it: its answer is a single
/// message, after a little progress. A subscription that falls this far behind is ended.
const RESPONDER_CAPACITY: usize = 256;

/// Where a request's messages go, in order, and when it ends. The engine only offers a message and never
/// waits for the client, so a slow client can't hold the loop. A handler that can't answer yet keeps the
/// responder in a timer or a task, and a subscription keeps it among the subscribers; the loop carries on
/// with other events meanwhile.
#[derive(Debug)]
pub struct Responder(mpsc::Sender<DaemonMessage>);

/// Where a request's messages arrive. It ends once the engine has dropped the responder.
pub type Responses = mpsc::Receiver<DaemonMessage>;

/// Why a message wasn't queued for its client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unsent {
    /// The client fell so far behind that its queue is full.
    Full,
    /// The client went away.
    Closed,
}

impl Responder {
    /// A responder, and where its messages arrive.
    pub fn new() -> (Self, Responses) {
        let (sender, receiver) = mpsc::channel(RESPONDER_CAPACITY);
        (Self(sender), receiver)
    }

    /// Sends where the request stands, before its result.
    pub(crate) fn progress(&self, progress: Progress) {
        let progress = match progress {
            Progress::Settling { until } => api_reply::Progress::Settling { until: until.into() },
            Progress::Waiting { until, back_at } => api_reply::Progress::Waiting {
                until: until.into(),
                back_at: back_at.into(),
            },
        };
        // Progress is only news: a client that went away needs none, and a unary request never fills
        // the queue.
        let _ = self.offer(DaemonMessage::Progress { progress });
    }

    /// Sends the request's result or error, its last message.
    fn finish(self, message: DaemonMessage) {
        // A client that went away needs no answer, and an answer always finds room in the queue.
        let _ = self.offer(message);
    }

    /// Answers a `daemon.shutdown`, which reaches the loop apart from other requests.
    pub(crate) fn shutting_down(self) {
        self.finish(DaemonMessage::Result {
            result: Outcome::ShuttingDown,
        });
    }

    /// Queues a message for the client, or says why it can't.
    fn offer(&self, message: DaemonMessage) -> Result<(), Unsent> {
        self.0.try_send(message).map_err(|error| match error {
            TrySendError::Full(_) => Unsent::Full,
            TrySendError::Closed(_) => Unsent::Closed,
        })
    }

    /// Whether the client has gone away, such as a hook whose session ended while its answer waited.
    pub(crate) fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    /// Returns once the client has gone away. It keeps a handle of its own on the channel, so it can be kept
    /// beside the responder; the connection ends only once both are dropped.
    pub(crate) fn closed(&self) -> impl Future<Output = ()> + 'static {
        let sender = self.0.clone();
        async move { sender.closed().await }
    }
}

impl<P: Ports> Engine<P> {
    /// Handles a request. A handler that answers later, from a timer or a task, takes the responder along.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per request kind, so every kind's dispatch reads in one place"
    )]
    pub(crate) async fn request(&mut self, request: Request, responder: Responder) {
        let result = match request {
            Request::AccountsList {
                apps,
                refresh,
                environment,
            } => {
                let result = self.accounts_list(apps, refresh, environment.as_ref()).await;
                return self.reply(responder, result);
            }
            Request::AccountsUse {
                app,
                account,
                environment,
            } => self.accounts_use(app, &account, environment.as_ref()).await,
            Request::AccountsNext { app, environment } => self.accounts_next(app, environment.as_ref()).await,
            Request::AccountsSetReserve {
                app,
                account,
                on,
                environment,
            } => self.accounts_set_reserve(app, &account, on, environment.as_ref()).await,
            Request::AccountsRename {
                app,
                account,
                new_name,
                environment,
            } => {
                self.accounts_rename(app, &account, new_name, environment.as_ref())
                    .await
            }
            Request::AccountsRemove {
                app,
                account,
                environment,
            } => self.accounts_remove(app, &account, environment.as_ref()).await,
            Request::AccountsReset {
                app,
                account,
                kind,
                reset_id,
                environment,
            } => match which_reset(kind, reset_id) {
                Ok(which) => self.accounts_reset(app, &account, which, environment.as_ref()).await,
                Err(rejection) => Err(rejection),
            },
            Request::AccountsVerify => Ok(Answer::Verified(self.verify().await)),
            Request::SettingsGet => Ok(Answer::Settings),
            Request::SettingsSetAutoSwap { app, value } => self.settings_set_auto_swap(app, value),
            Request::SettingsSetDebug { log, early_switch } => self.settings_set_debug(log, early_switch),
            Request::SessionTurnEnded(turn) => match turn_end(turn).and_then(|turn| self.waits_if_held(turn)) {
                // The verdict may wait for hours, so the handler sends it itself.
                Ok(turn) => return self.turn_ended(turn, responder).await,
                Err(rejection) => Err(rejection),
            },
            Request::SessionHold { app, session } => match held_app(app) {
                // The responder stays with the hold, which lasts until the client closes the connection.
                Ok(app) => return self.hold(app, session.id.into(), responder),
                Err(rejection) => Err(rejection),
            },
            Request::SignInBegin { app, environment } => self.sign_in_begin_request(app, environment.as_ref()).await,
            // Confirming can take several tries, so it answers on its own, maybe from a timer.
            Request::SignInFinish { sign_in } => return self.sign_in_finish(&sign_in, responder).await,
            Request::SignInCancel { sign_in } => self.sign_in_cancel(&sign_in).map_err(Rejection::from),
            Request::EventsSubscribe { apps, environment } => match listed_apps(apps) {
                // The responder stays with the subscriber, for the events after its result.
                Ok(apps) => return self.subscribe(apps, environment, responder).await,
                Err(rejection) => Err(rejection),
            },
            Request::RemoteStatus => self
                .remote_status()
                .await
                .map(|status| RemoteAnswer::Status(status).into())
                .map_err(Rejection::from),
            Request::RemoteSetup {
                account,
                folder,
                mode,
                title,
                cwd,
                confirm_unreserved,
                after_sign_in,
            } => {
                let ask = AccountRequest {
                    name: account,
                    confirm_unreserved,
                    after_sign_in,
                };
                self.remote_setup(remote::setup_request(folder, mode, title, cwd), ask)
                    .await
                    .map(|set_up| RemoteAnswer::SetUp(set_up).into())
                    .map_err(Rejection::from)
            }
            // Moves take up to a minute, so they answer on their own, from a task.
            Request::RemoteOn {
                sessions,
                host_sessions,
            } => {
                let hosts = remote::host_sessions(host_sessions);
                return self.remote_on(remote::selection(sessions), hosts, responder).await;
            }
            Request::RemoteOff {
                sessions,
                host_sessions,
                stop,
                caller_pid,
            } => {
                let hosts = remote::host_sessions(host_sessions);
                let inside = stop && self.inside_orchestrator(caller_pid).await;
                let waiter = Waiter::Off {
                    responder,
                    stop,
                    inside,
                };
                return self.remote_off(remote::selection(sessions), hosts, waiter).await;
            }
            Request::RemoteNew { folder, title } => {
                return self.remote_new(PathBuf::from(folder), title, responder).await;
            }
            Request::RemoteRemove { caller_pid } => return self.remote_remove(caller_pid, responder).await,
            Request::RemoteAttach { queued: Some(key), .. } => match TerminalKey::parse(&key) {
                // The answer waits for the move that queued the attach.
                Some(key) => return self.claim_attach(&key, responder),
                None => Err(Rejection::bad_request("queued", &"a terminal key")),
            },
            Request::RemoteAttach {
                session: Some(session), ..
            } => self.attach_named(session).await.map_err(Rejection::from),
            Request::RemoteAttach { .. } => Err(Rejection::bad_request("session", &"a session or a terminal key")),
            Request::DaemonShutdown => {
                self.stop();
                Ok(Answer::ShuttingDown)
            }
        };
        self.answer(responder, result);
    }

    /// Sends a handler's answer as the API's result, or its refusal or failure as the API's error.
    pub(crate) fn answer(&self, responder: Responder, result: Result<Answer, impl Into<Rejection>>) {
        let result = result
            .map_err(Into::into)
            .and_then(|answer| self.outcome(answer).map_err(Rejection::from));
        self.reply(responder, result);
    }

    fn reply(&self, responder: Responder, result: Result<Outcome, Rejection>) {
        responder.finish(match result {
            Ok(result) => DaemonMessage::Result { result },
            Err(rejection) => DaemonMessage::Error {
                error: self.api_error(rejection),
            },
        });
    }

    /// The snapshot of the apps asked for, every app when none are named. The active logins are saved first,
    /// and with `refresh` the usage is read; without it, the readings hotswap has stand.
    async fn accounts_list(
        &mut self,
        apps: Option<Vec<api::App>>,
        refresh: bool,
        environment: Option<&Environment>,
    ) -> Result<Outcome, Rejection> {
        let apps = listed_apps(apps)?;
        let reads = self.list(&apps, refresh).await;
        let accounts = self.snapshot(&apps, &reads, set_variables(environment));
        Ok(Outcome::Accounts { accounts })
    }

    async fn accounts_use(
        &mut self,
        app: api::App,
        account: &AccountRef,
        environment: Option<&Environment>,
    ) -> Result<Answer, Rejection> {
        let (app, key) = self.target(app, account, Reach::LiveLogin, environment).await?;
        Ok(self.use_account(app, &key).await?.into())
    }

    async fn accounts_next(&mut self, app: api::App, environment: Option<&Environment>) -> Result<Answer, Rejection> {
        let app = self.changing(app, Reach::LiveLogin, environment).await?;
        Ok(self.next(app).await?.into())
    }

    async fn accounts_set_reserve(
        &mut self,
        app: api::App,
        account: &AccountRef,
        on: bool,
        environment: Option<&Environment>,
    ) -> Result<Answer, Rejection> {
        let (app, key) = self.target(app, account, Reach::Records, environment).await?;
        Ok(self.reserve(app, key, on))
    }

    async fn accounts_rename(
        &mut self,
        app: api::App,
        account: &AccountRef,
        new_name: String,
        environment: Option<&Environment>,
    ) -> Result<Answer, Rejection> {
        let (app, key) = self.target(app, account, Reach::Records, environment).await?;
        let new_name = AccountName::new(new_name).map_err(|error| Rejection::bad_request("new_name", &error))?;
        Ok(self.rename(app, key, new_name)?)
    }

    async fn accounts_remove(
        &mut self,
        app: api::App,
        account: &AccountRef,
        environment: Option<&Environment>,
    ) -> Result<Answer, Rejection> {
        let (app, key) = self.target(app, account, Reach::Records, environment).await?;
        Ok(self.remove(app, key).await?)
    }

    /// Spends a banked reset. Without an app, the account's own saved logins say which app spends it. The desktop
    /// app can't, which is said before anything about the account.
    async fn accounts_reset(
        &mut self,
        app: Option<api::App>,
        account: &AccountRef,
        which: Which,
        environment: Option<&Environment>,
    ) -> Result<Answer, Rejection> {
        let app = match app {
            Some(app) => known_app(app)?,
            None => self.spending_app(account)?,
        };
        if !app.spends_resets() {
            return Err(Refusal::DesktopResets.into());
        }
        self.allows_changes(app, Reach::LiveLogin, environment).await?;
        let key = self.resolve(app, account)?;
        Ok(self.spend_reset(app, key, &which).await?)
    }

    /// The app that spends the account's resets, found from the apps it is saved for.
    fn spending_app(&self, account: &AccountRef) -> Result<App, Rejection> {
        let (AccountRef::Key(text) | AccountRef::Name(text)) = account;
        if let AccountRef::Name(name) = account {
            AccountName::new(name.as_str()).map_err(|error| Rejection::bad_request("name", &error))?;
        }
        let saved_for: Vec<App> = App::ALL
            .into_iter()
            .filter(|&app| self.resolve(app, account).is_ok())
            .collect();
        Ok(reset_app(&saved_for, text)?)
    }

    /// Sets the default with no app, or one app's setting. Only an app can follow the default.
    fn settings_set_auto_swap(&mut self, app: Option<api::App>, value: AutoSwapSetting) -> Result<Answer, Rejection> {
        let on = match value {
            AutoSwapSetting::On => Some(true),
            AutoSwapSetting::Off => Some(false),
            AutoSwapSetting::Default => None,
        };
        match (app.map(known_app).transpose()?, on) {
            (None, Some(on)) => Ok(self.set_auto_swap_default(on)),
            (None, None) => Err(Rejection::bad_request("value", "only an app can follow the default")),
            (Some(app), on) => Ok(self.set_app_auto_swap(app, on)?),
        }
    }

    /// Changes the debug settings given. The early switch goes first, so a value that breaks a rule
    /// changes nothing.
    fn settings_set_debug(
        &mut self,
        log: Option<bool>,
        early_switch: Option<api_settings::EarlySwitch>,
    ) -> Result<Answer, Rejection> {
        if let Some(early_switch) = early_switch {
            self.set_early_switch(early_switch_override(early_switch)?)?;
        }
        if let Some(log) = log {
            self.set_debug_log(log);
        }
        Ok(Answer::Settings)
    }

    async fn sign_in_begin_request(
        &mut self,
        app: api::App,
        environment: Option<&Environment>,
    ) -> Result<Answer, Rejection> {
        let app = self.changing(app, Reach::LiveLogin, environment).await?;
        Ok(self.sign_in_begin(app).await?)
    }

    /// The app a request changes the accounts or logins of, when its setup allows that where the client
    /// runs it.
    async fn changing(&self, app: api::App, reach: Reach, environment: Option<&Environment>) -> Result<App, Rejection> {
        let app = known_app(app)?;
        self.allows_changes(app, reach, environment).await?;
        Ok(app)
    }

    /// Refuses a change to the app's accounts or logins while its setup bypasses the saved login where the
    /// client runs it, or, for a change to its live login, while the app isn't there at all.
    async fn allows_changes(&self, app: App, reach: Reach, environment: Option<&Environment>) -> Result<(), Rejection> {
        match self.setup_problem(app, set_variables(environment)).await {
            Some(problem) if problem.refuses(reach) => Err(Refusal::SetupProblem { app, problem }.into()),
            _ => Ok(()),
        }
    }

    /// The app and the saved login a request that changes them names.
    async fn target(
        &self,
        app: api::App,
        account: &AccountRef,
        reach: Reach,
        environment: Option<&Environment>,
    ) -> Result<(App, AccountKey), Rejection> {
        let app = self.changing(app, reach, environment).await?;
        Ok((app, self.resolve(app, account)?))
    }

    /// The account key a reference names, which must be one of the app's saved logins. Handlers then work
    /// by key alone, so a rename between two requests can't redirect one.
    fn resolve(&self, app: App, account: &AccountRef) -> Result<AccountKey, Rejection> {
        match account {
            AccountRef::Key(key) => {
                let key = AccountKey::from(key.clone());
                match self.state.login(app, &key) {
                    Some(_) => Ok(key),
                    None => Err(Refusal::NoSuchKey { app, key }.into()),
                }
            }
            AccountRef::Name(name) => {
                let name = AccountName::new(name.as_str()).map_err(|error| Rejection::bad_request("name", &error))?;
                self.state
                    .named(app.service(), &name)
                    .filter(|saved| saved.logins.contains_key(&app))
                    .map(|saved| saved.account.key.clone())
                    .ok_or_else(|| Refusal::NoSuchAccount { app, name }.into())
            }
        }
    }
}

impl From<Used> for Answer {
    fn from(used: Used) -> Self {
        Answer::Used(used)
    }
}

/// The names of the variables set where the client runs the apps; none when it didn't say.
fn set_variables(environment: Option<&Environment>) -> &[String] {
    environment.map_or(&[], |environment| environment.set_variables.as_slice())
}

/// The apps a request names, every app when it names none. Each must be one this daemon knows.
fn listed_apps(apps: Option<Vec<api::App>>) -> Result<BTreeSet<App>, Rejection> {
    match apps {
        None => Ok(App::ALL.into_iter().collect()),
        Some(apps) => apps
            .into_iter()
            .map(|app| known_app(app).map_err(|_| Rejection::bad_request("apps", "an app this daemon doesn't know")))
            .collect(),
    }
}

/// What a spend takes: the kind asked for, or the reset with the id. A request that names neither takes a full
/// reset, so a reset of another kind is spent only when a request names it.
fn which_reset(kind: Option<api::ResetKind>, reset_id: Option<String>) -> Result<Which, Rejection> {
    match (kind, reset_id) {
        (Some(_), Some(_)) => Err(Rejection::bad_request("kind", "name a kind or a reset_id, not both")),
        (_, Some(id)) => Ok(Which::Id(id)),
        (None, None) => Ok(Which::Kind(Kind::Full)),
        (Some(kind), None) => Kind::try_from(kind)
            .map(Which::Kind)
            .map_err(|_| Rejection::bad_request("kind", "a kind this daemon doesn't know")),
    }
}

/// The app a request names, which this daemon must know.
fn known_app(app: api::App) -> Result<App, Rejection> {
    App::try_from(app).map_err(|_| Rejection::bad_request("app", "an app this daemon doesn't know"))
}

/// The app of a session a client holds: one whose sessions hotswap follows.
fn held_app(app: api::App) -> Result<App, Rejection> {
    match known_app(app)? {
        App::ClaudeDesktop => Err(Refusal::DesktopSessions.into()),
        app => Ok(app),
    }
}

/// The early-switch override a request sets: another percentage, off, or none for the default.
fn early_switch_override(early_switch: api_settings::EarlySwitch) -> Result<Option<EarlySwitch>, Rejection> {
    match early_switch {
        api_settings::EarlySwitch::Default => Ok(None),
        api_settings::EarlySwitch::Off => Ok(Some(EarlySwitch::Off)),
        api_settings::EarlySwitch::Percent { percent } => Ok(Some(EarlySwitch::Percent(percent))),
        api_settings::EarlySwitch::Other => Err(Rejection::bad_request(
            "early_switch",
            "a kind this daemon doesn't know",
        )),
    }
}

/// A turn end in the engine's terms, with whether the session's environment bypasses the saved login.
fn turn_end(turn: TurnEnded) -> Result<TurnEnd, Rejection> {
    let app = known_app(turn.app)?;
    let set = set_variables(turn.environment.as_ref());
    Ok(TurnEnd {
        app,
        // The remote config's own sessions set `CLAUDE_CONFIG_DIR` on purpose.
        bypasses_saved_login: !turn.remote
            && session::hook::bypasses_saved_login(app, |name| set.iter().any(|set| set == name)),
        remote: turn.remote,
        kind: match turn.outcome {
            TurnOutcome::Completed => TurnKind::Completed,
            TurnOutcome::UsageLimit => TurnKind::UsageLimit,
        },
        session_id: turn.session.id.into(),
        transcript_path: turn.session.transcript_path.map(PathBuf::from),
        cwd: turn.session.cwd,
        waits: turn.waits,
        app_pid: turn.app_pid,
    })
}
