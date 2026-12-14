//! Renewing saved `claude-code` logins before their refresh tokens expire. A saved login that no session uses
//! is never renewed by Claude Code, so without this it would expire after days unused. One timer stands at
//! the earliest time a login comes due; `core::login::renewal_due` says when that is.

use hotswap_core::login::{RenewalFacts, renewal_due};
use hotswap_core::model::{AccountKey, App, RenewalFailed, SignedOutReason};
use jiff::Timestamp;

use crate::accounts::usage::{RenewFailure, renew};
use crate::engine::Engine;
use crate::ports::Ports;
use crate::timers::Timer;

const APP: App = App::ClaudeCode;

impl<P: Ports> Engine<P> {
    /// Keeps one timer at the earliest time a saved login's renewal before expiry comes due.
    pub(crate) fn set_renewal_timer(&mut self) {
        self.timers.take(|timer| matches!(timer, Timer::RenewLogins));
        if let Some(at) = self.renewals().map(|(_, due)| due).min() {
            self.timers.add(at, Timer::RenewLogins);
        }
    }

    /// Renews each saved login whose renewal before expiry is due.
    pub(crate) async fn renew_due_logins(&mut self) {
        let now = self.now();
        let due: Vec<AccountKey> = self
            .renewals()
            .filter(|&(_, due)| due <= now)
            .map(|(key, _)| key)
            .collect();
        for key in due {
            self.renew_before_expiry(key).await;
        }
    }

    /// Each saved login hotswap renews before it expires, with when that is due.
    fn renewals(&self) -> impl Iterator<Item = (AccountKey, Timestamp)> {
        let last_active = self.state.app(APP).last_active;
        self.state.logins(APP).filter_map(move |(saved, login)| {
            let key = &saved.account.key;
            let failed = login.meta.renewal_failed.as_ref().map(|failed| failed.at);
            let facts = RenewalFacts {
                expires_at: login.meta.expires_at,
                signed_out: login.meta.signed_out.is_some(),
                last_active: last_active.as_ref() == Some(key),
                last_try: self.renewals_tried.get(key).copied().max(failed),
            };
            Some((key.clone(), renewal_due(&facts)?))
        })
    }

    async fn renew_before_expiry(&mut self, key: AccountKey) {
        let name = self.label(APP, &key);
        let now = self.now();
        self.renewals_tried.insert(key.clone(), now);
        let saved = match self.load_saved(APP, &key).await {
            Ok(Some(saved)) => saved,
            // A login removed since has nothing to renew.
            Ok(None) => return,
            Err(error) => return self.renewal_failed(&key, &name, self.describe(&error)),
        };
        // The app renews the login it uses; a renewal here would end the app's own tokens.
        if self.in_use(APP, &key, &saved).await {
            return self.debug(|| format!("{APP}: {name}'s login is in use, so it is renewed by the app"));
        }
        match renew(&*self.ports, &key, &saved).await {
            Ok(Some(renewed)) => {
                self.record_renewal(APP, &key, &renewed);
                self.log(&format!("{APP}: renewed {name}'s login before it expires"));
            }
            // Only the desktop app's logins aren't renewed.
            Ok(None) => {}
            Err(RenewFailure::Expired) => self.mark_signed_out(APP, &key, SignedOutReason::Expired),
            Err(RenewFailure::Failed(reason)) => self.renewal_failed(&key, &name, reason),
            Err(RenewFailure::Lost(failure)) => self.renewal_failed(&key, &name, failure.to_string()),
        }
    }

    /// Records a renewal that may work later. Only the expiry, once near, is the user's concern, and
    /// `doctor`'s warning about it gives this reason, so the log has it only when detailed.
    fn renewal_failed(&mut self, key: &AccountKey, name: &str, reason: String) {
        self.debug(|| format!("{APP}: couldn't renew {name}'s login before it expires ({reason})"));
        let at = self.now();
        if let Some(saved) = self.state.login_mut(APP, key) {
            saved.meta.renewal_failed = Some(RenewalFailed { at, reason });
        }
    }
}
