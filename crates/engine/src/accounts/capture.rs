//! Saving the apps' active logins: whose each one is, and whether it is a new account or a newer copy of
//! a saved one.

use std::collections::BTreeMap;
use std::fmt::Write;

use hotswap_core::login::{Identity, SaveReason, access_expired, codex_identity, overwrites_saved};
use hotswap_core::model::{Account, AccountKey, App, SignedOut, SignedOutReason};
use hotswap_core::naming::new_name;
use hotswap_core::output::messages;
use hotswap_core::secret::Secret;
use hotswap_core::service::{CallError, PROFILE_RETRY_DELAYS, retries_profile};
use hotswap_core::switching::new_login::Arrival;
use hotswap_core::switching::retention::{self, is_kept};
use hotswap_core::time::shift;
use jiff::SignedDuration;
use sha2::{Digest, Sha256};

use crate::accounts::listing::Seen;
use crate::engine::{Engine, EngineError};
use crate::login::{CodexLogin, Login, LoginError};
use crate::ports::{Anthropic, Clock, LoginSlot, OpenAi, Ports, Vault};
use crate::state::{CachedIdentity, SavedAccount, SavedLogin};

/// What an app's active login turned out to be.
pub(crate) enum Active {
    /// The app has no login.
    None,
    /// The app has a login whose account hotswap can't name, if it could read the login at all.
    Unknown(Option<Login>),
    /// The login belongs to a saved account.
    Known(KnownLogin),
}

pub(crate) struct KnownLogin {
    pub(super) key: AccountKey,
    login: Login,
    pub(super) saved: Saved,
}

/// What saving the active login did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Saved {
    /// It is a new account, or new on this app.
    New,
    /// It replaced an out-of-date saved copy.
    Updated,
    Unchanged,
}

impl Active {
    pub(crate) fn key(&self) -> Option<&AccountKey> {
        match self {
            Active::Known(known) => Some(&known.key),
            Active::None | Active::Unknown(_) => None,
        }
    }

    pub(super) fn login(&self) -> Option<&Login> {
        match self {
            Active::Known(known) => Some(&known.login),
            Active::Unknown(login) => login.as_ref(),
            Active::None => None,
        }
    }
}

/// Whom a login belongs to, and how sure hotswap is.
enum Identified {
    /// The service named the account: a profile call, or the claims of a token it issued.
    Confirmed(Identity),
    /// The desktop app's token cache names the account, but the service hasn't confirmed it.
    Named(AccountKey),
    /// Nothing named the account, but the tokens match this account's saved copy.
    SavedCopy(AccountKey),
    Unknown,
}

impl<P: Ports> Engine<P> {
    /// Reads the app's active login and saves it: a new account under a new name, or a newer copy of a
    /// saved one as `reason` allows. The app's look follows what was read.
    pub(crate) async fn save_active(&mut self, app: App, reason: SaveReason) -> Result<Active, EngineError> {
        let active = self.read_and_save_active(app, reason).await;
        // A login that can't be read counts as one nobody can name, as `active` treats it.
        let seen = active.as_ref().map_or(Seen::Unsaved, Seen::of);
        self.saw_active(app, seen);
        active
    }

    async fn read_and_save_active(&mut self, app: App, reason: SaveReason) -> Result<Active, EngineError> {
        let parts = self
            .ports
            .login_slot(app)
            .read_active()
            .await
            .map_err(EngineError::port("read the active login"))?;
        let Some(parts) = parts else {
            return Ok(Active::None);
        };
        match Login::parse(app, parts) {
            Ok(login) => self.save_login(login, reason).await,
            Err(LoginError::Empty) => Ok(Active::None),
            Err(error) => {
                self.log(&format!("{app}: the active login can't be read: {error}"));
                Ok(Active::Unknown(None))
            }
        }
    }

    /// The app's active login, saved if it is new or newer. A login that can't be read is logged and
    /// counts as one nobody can name, so nothing switches away from it.
    pub(crate) async fn active(&mut self, app: App) -> Active {
        self.save_active(app, SaveReason::Refresh)
            .await
            .unwrap_or_else(|error| {
                self.log(&format!("{app}: {}", self.describe(&error)));
                Active::Unknown(None)
            })
    }

    /// Saves a login the app uses or is about to use.
    pub(super) async fn save_login(&mut self, login: Login, reason: SaveReason) -> Result<Active, EngineError> {
        let app = login.app();
        let (key, identity) = match self.identify(&login).await {
            Identified::Confirmed(identity) => (identity.key.clone(), Some(identity)),
            Identified::Named(key) | Identified::SavedCopy(key) => (key, None),
            Identified::Unknown => return Ok(self.unidentified(login, reason)),
        };
        let has_saved_copy = self.state.login(app, &key).is_some();
        let saved_copy = if has_saved_copy {
            self.load_saved(app, &key).await.unwrap_or_else(|error| {
                self.log(&format!(
                    "{app}: {}; replacing it with the active login",
                    self.describe(&error)
                ));
                None
            })
        } else {
            None
        };
        let login = match (login, &saved_copy) {
            // A running session can write back a `~/.claude.json` that names another account. The login
            // is the token's, so it keeps the account it was saved with.
            (Login::ClaudeCode(login), Some(Login::ClaudeCode(saved)))
                if login.named_account.as_ref().map(|named| &named.key) != Some(&key) =>
            {
                Login::ClaudeCode(login.with_account_of(saved))
            }
            (login, _) => login,
        };

        let saved = if has_saved_copy {
            let differs = saved_copy.as_ref().is_none_or(|saved| login.differs_from(saved));
            if overwrites_saved(app, reason, differs) {
                self.put(app, &key, &login).await?;
                Saved::Updated
            } else {
                Saved::Unchanged
            }
        } else {
            let Some(identity) = self.confirm_new(&login, &key, identity).await else {
                self.log(&format!(
                    "{app}: couldn't tell which account is signed in, so it isn't saved yet"
                ));
                return Ok(Active::Unknown(Some(login)));
            };
            self.put(app, &key, &login).await?;
            self.add_login(app, identity);
            Saved::New
        };

        if saved != Saved::Unchanged || reason == SaveReason::SignIn {
            self.clear_signed_out(app, &key);
        }
        if saved != Saved::Unchanged
            && let Some(name) = self.name(app, &key)
        {
            self.log(&messages::signed_in(app, &name, saved == Saved::New));
        }
        // The active login is read live, so its expiry is always current. A saved copy with new tokens is one
        // that works, so an earlier failed renewal no longer matters.
        if let Some(meta) = self.state.login_mut(app, &key).map(|saved| &mut saved.meta) {
            meta.expires_at = login.refresh_expires_at();
            if saved != Saved::Unchanged {
                meta.renewal_failed = None;
            }
        }
        self.state.app_mut(app).last_active = Some(key.clone());
        if saved == Saved::New && app == App::ClaudeCode {
            self.approve_session_moves().await;
        }
        Ok(Active::Known(KnownLogin { key, login, saved }))
    }

    /// Handles a login file that changed and settled.
    pub(crate) async fn capture_change(&mut self, app: App) {
        let before = self.state.app(app).last_active.clone();
        match self.save_active(app, SaveReason::Refresh).await {
            Ok(Active::None) => self.logged_out(app).await,
            // The app moved to another account by itself, such as by `/login`. hotswap's own switches set
            // the last active account first, and a sign-in under way checks the account when it finishes.
            Ok(Active::Known(known)) if before.as_ref() != Some(&known.key) && !self.signing_in(app) => {
                self.check_new_login(app, &known.key, Arrival::Noticed).await;
            }
            Ok(Active::Known(_) | Active::Unknown(_)) => {}
            Err(error) => self.log(&format!("{app}: {}", self.describe(&error))),
        }
    }

    /// The app's login is gone, which only logging out does. Codex's last active account is the one that
    /// logged out; Claude Code's logout leaves no trace of whose session ended, so the service is asked.
    async fn logged_out(&mut self, app: App) {
        let Some(key) = self.state.app_mut(app).last_active.take() else {
            return;
        };
        match app {
            App::Codex => self.mark_signed_out(app, &key, SignedOutReason::LoggedOut),
            App::ClaudeCode | App::ClaudeDesktop => {
                let targets = self
                    .state
                    .logins(app)
                    .map(|(saved, _)| (app, saved.account.key.clone()))
                    .collect();
                self.read_usage(targets, &BTreeMap::new(), true).await;
            }
        }
    }

    /// Marks a saved login as signed out, logging the mark once.
    pub(super) fn mark_signed_out(&mut self, app: App, key: &AccountKey, reason: SignedOutReason) {
        let at = self.now();
        let Some(saved) = self.state.login_mut(app, key) else {
            return;
        };
        if saved.meta.signed_out.is_some() {
            return;
        }
        saved.meta.signed_out = Some(SignedOut { at, reason });
        if let Some(name) = self.name(app, key) {
            self.log(&messages::signed_out_log(app, &name, reason));
        }
    }

    pub(super) fn clear_signed_out(&mut self, app: App, key: &AccountKey) {
        if let Some(saved) = self.state.login_mut(app, key) {
            saved.meta.signed_out = None;
        }
    }

    /// An active login nobody can name. Without its account, it can't be saved.
    fn unidentified(&self, login: Login, reason: SaveReason) -> Active {
        let app = login.app();
        match reason {
            SaveReason::Outgoing => self.log(&format!(
                "{app}: couldn't identify the active login, so it goes without being saved"
            )),
            SaveReason::Refresh | SaveReason::SignIn => {
                self.debug(|| format!("{app}: couldn't identify the active login"));
            }
        }
        Active::Unknown(Some(login))
    }

    async fn identify(&mut self, login: &Login) -> Identified {
        match login {
            Login::ClaudeCode(code) => {
                // An expired token can't be asked about; its saved copy may still name it.
                if !access_expired(App::ClaudeCode, code.expires_at, self.now())
                    && let Some(identity) = self.profile(&code.access_token).await
                {
                    return Identified::Confirmed(identity);
                }
                self.match_saved_copy(login).await
            }
            Login::ClaudeDesktop(desktop) => match desktop.account() {
                Some(key) => Identified::Named(key.clone()),
                None => self.match_saved_copy(login).await,
            },
            Login::Codex(codex) => match self.codex_identity(codex) {
                Some(identity) => Identified::Confirmed(identity),
                None => self.match_saved_copy(login).await,
            },
        }
    }

    /// Whom a Codex login's `id_token` names. OpenAI issued the token, so it counts as confirmed.
    pub(super) fn codex_identity(&self, login: &CodexLogin) -> Option<Identity> {
        let claims = self.ports.openai().claims(&login.id_token)?;
        codex_identity(&claims, login.workspace.as_deref())
    }

    /// The saved login that is the same session as `login`, when nothing names its account.
    async fn match_saved_copy(&mut self, login: &Login) -> Identified {
        let app = login.app();
        let keys: Vec<AccountKey> = self
            .state
            .logins(app)
            .map(|(saved, _)| saved.account.key.clone())
            .collect();
        for key in keys {
            match self.load_saved(app, &key).await {
                Ok(Some(saved)) if login.shares_refresh_token(&saved) || !login.differs_from(&saved) => {
                    return Identified::SavedCopy(key);
                }
                Ok(_) => {}
                Err(error) => self.log(&format!("{app}: {}", self.describe(&error))),
            }
        }
        Identified::Unknown
    }

    /// The identity a new saved login is filed under, once the service confirms it. A Claude Code login
    /// also needs `~/.claude.json` to name the token's account, so the login carries its own profile.
    async fn confirm_new(&mut self, login: &Login, key: &AccountKey, identity: Option<Identity>) -> Option<Identity> {
        match login {
            Login::ClaudeCode(code) => {
                let named = code.named_account.as_ref().filter(|named| &named.key == key)?;
                identity.map(|identity| Identity {
                    email: identity.email.or_else(|| named.email.clone()),
                    display_name: identity.display_name.or_else(|| named.display_name.clone()),
                    key: identity.key,
                })
            }
            Login::ClaudeDesktop(desktop) => {
                let now = self.now();
                let tokens: Vec<Secret<String>> = desktop.tokens_to_try(now).cloned().collect();
                for token in &tokens {
                    if let Some(identity) = self.profile(token).await {
                        return (&identity.key == key).then_some(identity);
                    }
                }
                None
            }
            Login::Codex(_) => identity,
        }
    }

    /// Whom an Anthropic access token belongs to: from the cache, else the profile endpoint, which is
    /// tried again when it can't be reached.
    pub(super) async fn profile(&mut self, token: &Secret<String>) -> Option<Identity> {
        self.profile_or_unreachable(token).await.ok().flatten()
    }

    /// `profile`, telling a token Anthropic didn't identify (`None`) from one it couldn't be asked about
    /// (the error), for a caller that must not take the second as an answer.
    pub(super) async fn profile_or_unreachable(
        &mut self,
        token: &Secret<String>,
    ) -> Result<Option<Identity>, CallError> {
        let hash = token_hash(token);
        let now = self.now();
        if let Some(cached) = self
            .state
            .identities
            .get(&hash)
            .filter(|cached| is_kept(cached.at, retention::IDENTITY, now))
        {
            return Ok(Some(cached.identity.clone()));
        }
        let mut delays = PROFILE_RETRY_DELAYS.into_iter();
        let identity = loop {
            match self.ports.anthropic().profile(token).await {
                Ok(identity) => break identity,
                Err(error) if retries_profile(&error) => {
                    let Some(delay) = delays.next() else {
                        self.log(&format!("couldn't reach Anthropic to identify a login: {error}"));
                        return Err(error);
                    };
                    self.sleep(delay).await;
                }
                Err(error) => {
                    self.debug(|| format!("Anthropic didn't identify a login: {error}"));
                    return Ok(None);
                }
            }
        };
        let at = self.now();
        self.state.identities.insert(
            hash,
            CachedIdentity {
                identity: identity.clone(),
                at,
            },
        );
        Ok(Some(identity))
    }

    /// Files a new saved login under its account, creating the account with a new name if it is new.
    fn add_login(&mut self, app: App, identity: Identity) {
        let service = app.service();
        if let Some(saved) = self.state.account_mut(service, &identity.key) {
            saved.logins.insert(app, SavedLogin::default());
            if saved.account.email.is_none() {
                saved.account.email = identity.email;
            }
            return;
        }
        let name = new_name(identity.display_name.as_deref(), identity.email.as_deref(), |name| {
            self.state.named(service, name).is_some()
        });
        self.state.accounts.push(SavedAccount {
            account: Account {
                key: identity.key,
                service,
                name,
                email: identity.email,
            },
            logins: [(app, SavedLogin::default())].into(),
        });
    }

    pub(super) async fn load_saved(&self, app: App, key: &AccountKey) -> Result<Option<Login>, EngineError> {
        let parts = self
            .ports
            .vault()
            .get(app, key)
            .await
            .map_err(EngineError::port("read a saved login"))?;
        parts
            .map(|parts| Login::parse(app, parts))
            .transpose()
            .map_err(EngineError::login("read a saved login"))
    }

    async fn put(&self, app: App, key: &AccountKey, login: &Login) -> Result<(), EngineError> {
        self.ports
            .vault()
            .put(app, key, login.parts())
            .await
            .map_err(EngineError::port("save a login"))
    }

    async fn sleep(&self, duration: SignedDuration) {
        let clock = self.ports.clock();
        clock.sleep_until(shift(clock.now(), duration)).await;
    }
}

/// The identity cache's key for a token: its SHA-256 hash, so state holds no token.
fn token_hash(token: &Secret<String>) -> String {
    let digest = Sha256::digest(token.expose().as_bytes());
    // Two hex digits a byte.
    digest
        .iter()
        .fold(String::with_capacity(digest.len() * 2), |mut hex, byte| {
            // Writing to a `String` can't fail.
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}
