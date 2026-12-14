//! Switching an app to another login: stop what holds the login in memory, save the outgoing login,
//! write the target, record the switch, and bring back what was stopped.

use hotswap_core::login::SaveReason;
use hotswap_core::model::{AccountKey, App, SignedOutReason};
use hotswap_core::output::messages;
use hotswap_core::refusal::Refusal;
use hotswap_core::switching::{Reopen, Restore};
use jiff::SignedDuration;

use crate::accounts::capture::{Active, Saved};
use crate::accounts::listing::Seen;
use crate::accounts::usage::{RenewFailure, renew, renew_if_expired};
use crate::autoswap::codex::Usable;
use crate::engine::{Engine, EngineError};
use crate::login::{Login, LoginError};
use crate::notice::{Notice, Trigger};
use crate::ports::{AppControl, LoginSlot, Ports};
use crate::state::Switch;
use crate::timers::Timer;

/// How long an app gets to quit before the switch fails.
const QUIT_WAIT: SignedDuration = SignedDuration::from_secs(20);

/// The login a switch installs.
pub(crate) enum Target {
    /// An account's saved login.
    Saved(AccountKey),
    /// A login just signed in to outside the app, saved once it is installed.
    New(Login),
}

/// Whether hotswap could tell if the app runs, which a switch needs to know before anything it does that can
/// renew a login: a check that failed fails the switch. Whether the app runs is asked again just before the
/// switch quits it, since the app can open or quit during a usage read or a renewal.
pub(crate) struct RunCheck {
    app: App,
    told: Result<(), EngineError>,
}

impl RunCheck {
    /// Whether a switch can go ahead on this check. A renewal for one that can't would end a refresh token
    /// for nothing.
    pub(crate) fn passed(&self) -> bool {
        self.told.is_ok()
    }
}

/// What a switch did.
pub(crate) struct Switched {
    /// The account switched from, when hotswap knew it.
    pub(crate) from: Option<AccountKey>,
    pub(crate) key: AccountKey,
    /// How a new login was saved; `None` for a saved one.
    pub(super) saved: Option<Saved>,
    /// What the switch stopped and couldn't bring back.
    pub(crate) warnings: Vec<Restore>,
}

impl<P: Ports> Engine<P> {
    /// Checks whether the app runs, for a switch. A caller that reads usage to choose the switch's target
    /// checks before that read, through [`Engine::read_to_switch`], since the read can renew logins.
    pub(crate) async fn check_runs(&self, app: App) -> RunCheck {
        RunCheck {
            app,
            told: self.is_open(app).await.map(drop),
        }
    }

    /// Switches the checked app to `target`. `trigger` says why to subscribers, and `why` says it in the log.
    /// Whatever the switch stopped is brought back even when a step fails.
    pub(crate) async fn switch(
        &mut self,
        check: RunCheck,
        target: Target,
        trigger: Trigger,
        why: &str,
    ) -> Result<Switched, EngineError> {
        let app = check.app;
        // A check that failed fails the switch before it renews the target.
        check.told?;
        let (login, key) = match target {
            Target::Saved(key) => (self.prepare(app, &key).await?, Some(key)),
            Target::New(login) => (login, None),
        };
        // Asked again, as the app may have opened or quit since the check: one running as the login is written
        // could write its own back over it.
        let reopen = self.reopen_as(app).await?;
        let result = self.switch_steps(app, login, key, reopen.is_some(), why).await;
        let warnings = self.restore(app, reopen).await;
        let (from, key, saved) = result?;
        // A step of its own, so the renewal never holds up the switch's answer or fails it.
        if app == App::ClaudeCode
            && let Some(outgoing) = from.as_ref().filter(|&outgoing| *outgoing != key)
        {
            self.timers
                .add(self.now(), Timer::RenewOutgoing { key: outgoing.clone() });
        }
        self.login_changed_for_waits(app, true);
        self.continue_stalled_threads(app, Usable::Switch);
        self.notify(Notice::Switched {
            app,
            from: from.clone(),
            to: key.clone(),
            trigger,
        });
        Ok(Switched {
            from,
            key,
            saved,
            warnings,
        })
    }

    /// The switch's steps; returns the outgoing account, the account switched to, and how a new login was
    /// saved.
    async fn switch_steps(
        &mut self,
        app: App,
        login: Login,
        key: Option<AccountKey>,
        was_open: bool,
        why: &str,
    ) -> Result<(Option<AccountKey>, AccountKey, Option<Saved>), EngineError> {
        if was_open && !self.quit(app).await? {
            return Err(Refusal::AppDidNotQuit { app }.into());
        }
        // The app writes its login back as it quits, so the outgoing login is read only now.
        let outgoing = self.save_active(app, SaveReason::Outgoing).await?;
        // Before the login changes, so no running session sees the new account without the approval.
        if app == App::ClaudeCode {
            self.approve_session_moves().await;
        }
        self.ports
            .login_slot(app)
            .write_active(login.parts())
            .await
            .map_err(EngineError::port("write the login"))?;
        let (key, saved) = match key {
            Some(key) => (key, None),
            None => match self.save_login(login, SaveReason::SignIn).await? {
                Active::Known(known) => (known.key, Some(known.saved)),
                Active::None | Active::Unknown(_) => return Err(Refusal::AccountUnconfirmed { app }.into()),
            },
        };
        let at = self.now();
        let state = self.state.app_mut(app);
        state.last_switch = Some(Switch { at, to: key.clone() });
        state.last_active = Some(key.clone());
        self.saw_active(app, Seen::Saved(key.clone()));
        let from = outgoing
            .key()
            .map_or_else(|| String::from("an unsaved login"), |from| self.label(app, from));
        let to = self.label(app, &key);
        self.log(&format!("{app}: {why}: {from} -> {to}"));
        Ok((outgoing.key().cloned(), key, saved))
    }

    /// The target's saved login, renewed first if it has expired, unless the app may hold it.
    async fn prepare(&mut self, app: App, key: &AccountKey) -> Result<Login, EngineError> {
        let login = self
            .load_saved(app, key)
            .await?
            .ok_or_else(|| EngineError::missing("find the saved login"))?;
        // A renewal would end the refresh token the app may hold; the app renews the login itself.
        if self.in_use(app, key, &login).await {
            return Ok(login);
        }
        match renew_if_expired(&*self.ports, key, &login).await {
            Ok(Some(renewed)) => {
                self.record_renewal(app, key, &renewed);
                Ok(renewed)
            }
            Ok(None) => Ok(login),
            Err(RenewFailure::Expired) => {
                self.mark_signed_out(app, key, SignedOutReason::Expired);
                Err(self.signed_out_refusal(app, key))
            }
            // A passing failure leaves the refresh token working, and the app renews the login itself.
            Err(RenewFailure::Failed(reason)) => {
                self.log(&format!("{app}: {reason}; switching to it anyway"));
                Ok(login)
            }
            // The renewal ended the saved tokens, so the app would be signed out on them.
            Err(RenewFailure::Lost(failure)) => Err(EngineError::Failed(failure)),
        }
    }

    /// Renews the saved login a `claude-code` switch left. A running session keeps its access token in
    /// memory and reads the login again only after a 401, so ending that token moves every session still
    /// on it to the new account. The login the app uses again by now is never renewed, since the app
    /// renews it itself.
    pub(crate) async fn renew_outgoing(&mut self, key: AccountKey) {
        let app = App::ClaudeCode;
        let name = self.label(app, &key);
        let saved = match self.load_saved(app, &key).await {
            Ok(Some(saved)) => saved,
            // A login removed since has nothing to renew.
            Ok(None) => return,
            Err(error) => return self.log(&format!("{app}: {}", self.describe(&error))),
        };
        // Without a refresh token the login can't be renewed, and its access token still works.
        if saved.refresh_token().is_none() || self.in_use(app, &key, &saved).await {
            return;
        }
        match renew(&*self.ports, &key, &saved).await {
            Ok(Some(renewed)) => {
                self.record_renewal(app, &key, &renewed);
                self.log(&format!("{app}: moved sessions still on {name} to the account in use"));
            }
            // Only the desktop app's logins aren't renewed.
            Ok(None) => {}
            Err(RenewFailure::Expired) => self.mark_signed_out(app, &key, SignedOutReason::Expired),
            Err(RenewFailure::Failed(reason)) => self.log(&format!(
                "{app}: sessions still on {name} stay on it until they restart ({reason})"
            )),
            Err(RenewFailure::Lost(failure)) => self.log(&format!(
                "{app}: sessions still on {name} stay on it until they restart ({failure})"
            )),
        }
    }

    /// Whether the app uses the account's login: it is the account last seen active, or the app's login has
    /// the saved login's refresh token. A login that can't be read counts as in use.
    pub(super) async fn in_use(&self, app: App, key: &AccountKey, saved: &Login) -> bool {
        if self.state.app(app).last_active.as_ref() == Some(key) {
            return true;
        }
        match self.ports.login_slot(app).read_active().await {
            Ok(Some(parts)) => match Login::parse(app, parts) {
                Ok(active) => active.shares_refresh_token(saved),
                Err(LoginError::Empty) => false,
                Err(_) => true,
            },
            Ok(None) => false,
            Err(_) => true,
        }
    }

    /// The refusal to switch to a signed-out login, with the reason and the account's email.
    pub(crate) fn signed_out_refusal(&self, app: App, key: &AccountKey) -> EngineError {
        let Some(saved) = self.state.account(app.service(), key) else {
            return EngineError::missing("find the account");
        };
        let reason = self
            .state
            .login(app, key)
            .and_then(|login| login.meta.signed_out.as_ref())
            .map_or(SignedOutReason::Rejected, |mark| mark.reason);
        Refusal::SignedOut {
            app,
            name: saved.account.name.clone(),
            reason,
            email: saved.account.email.clone(),
        }
        .into()
    }

    /// Whether the app runs. An app that may be running could write its login back over the one a change
    /// writes, so a check that fails is an error, not a no.
    pub(super) async fn is_open(&self, app: App) -> Result<bool, EngineError> {
        match self.ports.app_control(app) {
            Some(control) => control
                .is_running()
                .await
                .map_err(EngineError::port("tell whether the app runs")),
            None => Ok(false),
        }
    }

    pub(super) async fn quit(&self, app: App) -> Result<bool, EngineError> {
        match self.ports.app_control(app) {
            Some(control) => control.quit(QUIT_WAIT).await.map_err(EngineError::port("quit the app")),
            None => Ok(true),
        }
    }

    /// Whether the app runs, and if it does, how a switch brings it back once it has quit it. The windows are
    /// counted only for an app whose reopening depends on them.
    async fn reopen_as(&self, app: App) -> Result<Option<Reopen>, EngineError> {
        if !self.is_open(app).await? {
            return Ok(None);
        }
        let Some(control) = self.ports.app_control(app) else {
            return Ok(None);
        };
        let shows_window = if Reopen::depends_on_window(app) {
            control
                .shows_window()
                .await
                .inspect_err(|error| self.log(&format!("{app}: couldn't count the app's windows: {error}")))
                .ok()
        } else {
            None
        };
        Ok(Some(Reopen::after(app, shows_window)))
    }

    /// Brings back what a switch stopped: restarts Codex's background daemon, which reads the login only
    /// when it starts, and reopens an app that was open, as `reopen` says.
    pub(super) async fn restore(&self, app: App, reopen: Option<Reopen>) -> Vec<Restore> {
        let Some(control) = self.ports.app_control(app) else {
            return Vec::new();
        };
        let mut failed = Vec::new();
        if app == App::Codex
            && let Err(error) = control.restart_daemon().await
        {
            failed.push((Restore::RestartDaemon, error));
        }
        if let Some(how) = reopen
            && let Err(error) = control.open(how).await
        {
            failed.push((Restore::Reopen, error));
        }
        failed
            .into_iter()
            .map(|(restore, error)| {
                self.log(&format!("{} ({error})", messages::restore_failed(app, restore)));
                restore
            })
            .collect()
    }
}
