//! The daemon's half of signing in. The interactive sign-in runs in the client, which has the terminal and
//! the browser: the daemon saves the outgoing login and says what the client runs, then saves the new login
//! the sign-in made. For Codex the daemon makes the folder the new login goes to and reads it from there,
//! so no login ever passes through a client.
//!
//! A sign-in is under way from its begin until it is finished, cancelled, expires, gives way to the app's
//! next one, or the daemon stops. Each ending takes it out of the open ones with its expiry timer, so
//! finishing an ended sign-in is refused, and its folder is removed once.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use hotswap_core::login::{CLAUDE_SIGN_IN_ARGS, SIGN_IN_LIFETIME, SaveReason};
use hotswap_core::model::{AccountKey, App};
use hotswap_core::paths::{CLAUDE_PROGRAM, CODEX_HOME_VAR};
use hotswap_core::refusal::Refusal;
use hotswap_core::switching::new_login::Arrival;
use hotswap_core::switching::{Reopen, Restore};
use hotswap_core::time::shift;
use jiff::SignedDuration;

use crate::accounts::capture::{Active, Saved};
use crate::accounts::listing::Seen;
use crate::accounts::switch::Target;
use crate::answer::{AfterOut, Answer, OutAtSignIn, SignInStarted, SignInStep};
use crate::api::Responder;
use crate::engine::{Engine, EngineError};
use crate::login::{Login, LoginError};
use crate::notice::{Notice, Trigger};
use crate::ports::{AppControl, LoginParts, LoginSlot, Ports, SignInHomes};
use crate::timers::Timer;

/// How many times the daemon tries to confirm a new sign-in's account.
const SIGN_IN_TRIES: u8 = 6;

/// The pause between those tries. The app may still be writing its files.
const SIGN_IN_RETRY: SignedDuration = SignedDuration::from_millis(500);

/// The sign-ins under way, by ID. Each also has a timer that ends it when it expires.
#[derive(Debug, Default)]
pub(crate) struct SignIns {
    open: BTreeMap<String, OpenSignIn>,
    started: u64,
}

/// A sign-in under way, for each app.
#[derive(Debug)]
enum OpenSignIn {
    ClaudeCode,
    ClaudeDesktop,
    Codex {
        /// The private folder the sign-in leaves its login in.
        home: PathBuf,
    },
}

impl OpenSignIn {
    fn app(&self) -> App {
        match self {
            OpenSignIn::ClaudeCode => App::ClaudeCode,
            OpenSignIn::ClaudeDesktop => App::ClaudeDesktop,
            OpenSignIn::Codex { .. } => App::Codex,
        }
    }
}

impl SignIns {
    /// Records a new sign-in and returns its ID. The run's ID is part of it, so a sign-in from before a
    /// restart is never taken for a new one.
    fn open(&mut self, run_id: &str, sign_in: OpenSignIn) -> String {
        self.started += 1;
        let id = format!("si-{run_id}-{}", self.started);
        self.open.insert(id.clone(), sign_in);
        id
    }

    fn take(&mut self, id: &str) -> Option<OpenSignIn> {
        self.open.remove(id)
    }

    /// The IDs of the sign-ins under way for the apps that match.
    fn ids(&self, matches: impl Fn(App) -> bool) -> Vec<String> {
        self.open
            .iter()
            .filter(|(_, open)| matches(open.app()))
            .map(|(id, _)| id.clone())
            .collect()
    }
}

/// Why a sign-in ended without being finished.
#[derive(Debug, Clone, Copy)]
enum Ended {
    Cancelled,
    Expired,
    /// Another sign-in for the same app began.
    Replaced,
    DaemonStopped,
}

impl Ended {
    /// Why, for the log.
    fn reason(self) -> &'static str {
        match self {
            Ended::Cancelled => "it was cancelled",
            Ended::Expired => "it wasn't finished in time",
            Ended::Replaced => "another one began",
            Ended::DaemonStopped => "the daemon stopped",
        }
    }
}

impl<P: Ports> Engine<P> {
    /// Starts a sign-in: saves the outgoing login, and says what the client runs to sign in. The desktop
    /// app signs in in the app instead. A new sign-in ends the app's one before, once it has started, so
    /// one that is refused changes nothing.
    pub(crate) async fn sign_in_begin(&mut self, app: App) -> Result<Answer, EngineError> {
        let (step, sign_in, warnings) = match app {
            App::ClaudeCode => {
                self.save_active(app, SaveReason::Outgoing).await?;
                let step = SignInStep::Run {
                    program: PathBuf::from(CLAUDE_PROGRAM),
                    args: CLAUDE_SIGN_IN_ARGS.map(String::from).to_vec(),
                    add_env: BTreeMap::new(),
                };
                (step, OpenSignIn::ClaudeCode, Vec::new())
            }
            App::ClaudeDesktop => (
                SignInStep::InApp,
                OpenSignIn::ClaudeDesktop,
                self.desktop_sign_in().await?,
            ),
            App::Codex => {
                let (step, home) = self.codex_sign_in_begin().await?;
                (step, OpenSignIn::Codex { home }, Vec::new())
            }
        };
        for earlier in self.sign_ins.ids(|open| open == app) {
            self.end_sign_in(&earlier, Ended::Replaced);
        }
        let id = self.sign_ins.open(&self.run_id, sign_in);
        let expires_at = shift(self.now(), SIGN_IN_LIFETIME);
        self.timers
            .add(expires_at, Timer::SignInExpires { sign_in: id.clone() });
        Ok(Answer::SignInStarted(SignInStarted {
            id,
            app,
            expires_at,
            step,
            warnings,
        }))
    }

    /// Finishes a sign-in: saves the login it made. Confirming a Claude app's login can take several
    /// tries, so this answers on its own, maybe from a timer.
    pub(crate) async fn sign_in_finish(&mut self, id: &str, responder: Responder) {
        let Some(open) = self.take_sign_in(id) else {
            return self.answer(responder, Err(Refusal::NoSuchSignIn));
        };
        match open {
            OpenSignIn::ClaudeCode | OpenSignIn::ClaudeDesktop => {
                self.confirm_sign_in(open.app(), SIGN_IN_TRIES, responder).await;
            }
            OpenSignIn::Codex { home } => {
                let result = self.codex_sign_in_finish(&home).await;
                self.answer(responder, result);
            }
        }
    }

    /// Ends a sign-in the client gave up on, such as one whose command failed.
    pub(crate) fn sign_in_cancel(&mut self, id: &str) -> Result<Answer, EngineError> {
        if self.end_sign_in(id, Ended::Cancelled) {
            Ok(Answer::SignInCancelled)
        } else {
            Err(Refusal::NoSuchSignIn.into())
        }
    }

    /// Ends a sign-in that wasn't finished in time. Every other ending drops this timer, so the sign-in is
    /// still under way.
    pub(crate) fn sign_in_expired(&mut self, id: &str) {
        self.end_sign_in(id, Ended::Expired);
    }

    /// Ends every sign-in, as the daemon stops.
    pub(crate) fn end_sign_ins(&mut self) {
        for id in self.sign_ins.ids(|_| true) {
            self.end_sign_in(&id, Ended::DaemonStopped);
        }
    }

    /// Takes a sign-in out of those under way, with its expiry timer.
    fn take_sign_in(&mut self, id: &str) -> Option<OpenSignIn> {
        let open = self.sign_ins.take(id)?;
        self.timers
            .take(|timer| matches!(timer, Timer::SignInExpires { sign_in } if sign_in == id));
        Some(open)
    }

    /// Ends a sign-in that won't be finished: removes its folder and logs why. Returns whether it was
    /// under way.
    fn end_sign_in(&mut self, id: &str, why: Ended) -> bool {
        let Some(open) = self.take_sign_in(id) else {
            return false;
        };
        match &open {
            OpenSignIn::ClaudeCode | OpenSignIn::ClaudeDesktop => {}
            OpenSignIn::Codex { home } => self.remove_sign_in_home(home),
        }
        self.log(&format!("{}: sign-in {id} ended: {}", open.app(), why.reason()));
        true
    }

    /// Saves the login a sign-in just made, trying again later while its account can't be confirmed. The
    /// responder waits in a timer between tries, so the loop handles other events meanwhile.
    pub(crate) async fn confirm_sign_in(&mut self, app: App, tries_left: u8, responder: Responder) {
        let before = self.state.app(app).last_active;
        let result = match self.save_active(app, SaveReason::SignIn).await {
            Ok(Active::Known(known)) => {
                // The app signed in to another account than it was last seen on, which is a switch.
                if before.as_ref() != Some(&known.key) {
                    self.notify(Notice::Switched {
                        app,
                        from: before,
                        to: known.key.clone(),
                        trigger: Trigger::SignIn,
                    });
                }
                Ok(self
                    .signed_in(app, known.key, known.saved == Saved::New, Vec::new())
                    .await)
            }
            Ok(Active::None | Active::Unreadable | Active::Unidentified(_)) if tries_left > 1 => {
                let at = shift(self.now(), SIGN_IN_RETRY);
                self.timers.add(
                    at,
                    Timer::ConfirmSignIn {
                        app,
                        tries_left: tries_left - 1,
                        responder,
                    },
                );
                return;
            }
            Ok(Active::None | Active::Unreadable | Active::Unidentified(_)) => Ok(Answer::SignInUnconfirmed(app)),
            Err(error) => Err(error),
        };
        self.answer(responder, result);
    }

    /// Starts a Codex sign-in in a new private folder. `codex login` logs out of any login it finds first,
    /// which would end that account's session, so it must not see the active one.
    async fn codex_sign_in_begin(&mut self) -> Result<(SignInStep, PathBuf), EngineError> {
        let app = App::Codex;
        self.save_active(app, SaveReason::Outgoing).await?;
        let control = self
            .ports
            .app_control(app)
            .ok_or_else(|| EngineError::missing("find the Codex app"))?;
        let program = control
            .sign_in_command()
            .await
            .map_err(EngineError::port("find the codex command"))?;
        let home = self
            .ports
            .sign_in_homes()
            .create()
            .map_err(EngineError::port("create the sign-in folder"))?;
        let step = SignInStep::Run {
            program,
            args: vec![String::from("login")],
            add_env: BTreeMap::from([(String::from(CODEX_HOME_VAR), home.clone())]),
        };
        Ok((step, home))
    }

    /// Reads the login `codex login` left in the sign-in's folder, removes the folder, and installs the
    /// login.
    async fn codex_sign_in_finish(&mut self, home: &Path) -> Result<Answer, EngineError> {
        let login = self.ports.sign_in_homes().read_login(home);
        // The folder holds a login, so it goes whatever happens next.
        self.remove_sign_in_home(home);
        let parts = login
            .map_err(EngineError::port("read the new login"))?
            .ok_or(Refusal::NoCodexLogin)?;
        self.codex_sign_in(parts).await
    }

    fn remove_sign_in_home(&self, home: &Path) {
        if let Err(error) = self.ports.sign_in_homes().remove(home) {
            self.log(&format!(
                "couldn't remove the sign-in folder {}: {error}",
                home.display()
            ));
        }
    }

    /// Installs the login `codex login` made, as one switch: another command may have switched while the
    /// browser was open, so whatever is active now is saved first.
    async fn codex_sign_in(&mut self, parts: LoginParts) -> Result<Answer, EngineError> {
        let login = match Login::parse(App::Codex, parts) {
            Ok(Login::Codex(login)) => login,
            Ok(_) | Err(LoginError::NotChatGpt | LoginError::Empty) => return Err(Refusal::ApiKeyLogin.into()),
            Err(source) => return Err(EngineError::login("read the new login")(source)),
        };
        // Once installed, the login must be saved, so its account is checked before anything changes.
        if self.codex_identity(&login).is_none() {
            return Err(Refusal::AccountUnconfirmed { app: App::Codex }.into());
        }
        let check = self.check_runs(App::Codex).await;
        let switched = self
            .switch(check, Target::New(Login::Codex(login)), Trigger::SignIn, "login")
            .await?;
        Ok(self
            .signed_in(
                App::Codex,
                switched.key,
                switched.saved == Some(Saved::New),
                switched.warnings,
            )
            .await)
    }

    /// The answer to a finished sign-in, once the new account's usage is checked: an account that is out
    /// already would fail the app's next turn, so auto-swap moves off it now.
    async fn signed_in(&mut self, app: App, key: AccountKey, new_account: bool, mut warnings: Vec<Restore>) -> Answer {
        let out = self.check_new_login(app, &key, Arrival::SignIn).await;
        if let Some(OutAtSignIn {
            then: AfterOut::Switched { warnings: more, .. },
            ..
        }) = &out
        {
            for restore in more {
                if !warnings.contains(restore) {
                    warnings.push(*restore);
                }
            }
        }
        Answer::SignedIn {
            app,
            key,
            new_account,
            warnings,
            out,
        }
    }

    /// Whether a sign-in through hotswap is under way for the app; its finish checks the new login.
    pub(crate) fn signing_in(&self, app: App) -> bool {
        !self.sign_ins.ids(|open| open == app).is_empty()
    }

    /// The desktop app's sign-in: quit the app, save its login, remove the login from this machine
    /// without signing out, and open the app at its sign-in screen. Signing out would end the session on
    /// Anthropic's side, and the saved copy would then open at the sign-in screen too. Returns what
    /// reopening the app couldn't bring back.
    async fn desktop_sign_in(&mut self) -> Result<Vec<Restore>, EngineError> {
        let app = App::ClaudeDesktop;
        let was_open = self.is_open(app).await?;
        if let Err(error) = self.clear_desktop_login(was_open).await {
            self.restore(app, was_open.then_some(Reopen::Shown)).await;
            return Err(error);
        }
        // The app opens at its sign-in screen whether or not it was open.
        Ok(self.restore(app, Some(Reopen::Shown)).await)
    }

    async fn clear_desktop_login(&mut self, was_open: bool) -> Result<(), EngineError> {
        let app = App::ClaudeDesktop;
        if was_open && !self.quit(app).await? {
            return Err(Refusal::AppDidNotQuit { app }.into());
        }
        match self.save_active(app, SaveReason::Outgoing).await {
            Ok(Active::Known(_) | Active::None) => {}
            Ok(Active::Unreadable | Active::Unidentified(_)) => return Err(Refusal::CannotSaveLogin { app }.into()),
            Err(error) => {
                self.log(&format!("{app}: {}", self.describe(&error)));
                return Err(Refusal::CannotSaveLogin { app }.into());
            }
        }
        self.ports
            .login_slot(app)
            .clear()
            .await
            .map_err(EngineError::port("clear the desktop app's login"))?;
        self.state.app_mut(app).last_active = None;
        self.saw_active(app, Seen::None);
        Ok(())
    }
}
