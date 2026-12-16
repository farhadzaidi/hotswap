//! The check when an app's active login becomes an account hotswap didn't switch to itself: a sign-in, or a
//! login the watch noticed. The account may be out already, and the app's next turn would fail at its limit
//! before anything else moved it, so its usage is read now and auto-swap moves off it as at a limit. Nothing
//! failed at the new login, but sessions may wait at the usage limit for an account with room, so their
//! waits decide again, and a new account that isn't out continues the stalled Codex threads.

use std::collections::BTreeMap;

use hotswap_core::model::{AccountKey, App};
use hotswap_core::switching::new_login::{self, Arrival, Then};
use hotswap_core::usage::cache::{Freshness, Read};

use crate::accounts::switch::Target;
use crate::answer::{AfterOut, OutAtSignIn};
use crate::autoswap::codex::Usable;
use crate::engine::Engine;
use crate::notice::Trigger;
use crate::ports::Ports;

impl<P: Ports> Engine<P> {
    /// Checks the app's new active login, `key`, and switches off it when it is out and auto-swap may, then
    /// lets the sessions waiting at the usage limit decide again and, when it isn't out, the stalled threads
    /// continue. Returns what it found when the account is
    /// out; `None` when it has room, its usage is unknown, or nothing was read.
    pub(crate) async fn check_new_login(
        &mut self,
        app: App,
        key: &AccountKey,
        arrival: Arrival,
    ) -> Option<OutAtSignIn> {
        let out = self.check_new_login_usage(app, key, arrival).await;
        match &out {
            // A switch off the new login has let the waits decide and the stalled threads continue already.
            Some(OutAtSignIn {
                then: AfterOut::Switched { .. },
                ..
            }) => {}
            Some(_) => self.login_changed_for_waits(app, false),
            None => {
                self.login_changed_for_waits(app, false);
                self.continue_stalled_threads(app, Usable::NewLogin);
            }
        }
        out
    }

    async fn check_new_login_usage(&mut self, app: App, key: &AccountKey, arrival: Arrival) -> Option<OutAtSignIn> {
        let auto_swap = self.settings.auto_swap(app);
        let saved_logins = self.state.logins(app).count();
        if !new_login::reads_usage(arrival, app, auto_swap, saved_logins) {
            return None;
        }
        let active = self.refresh_active(app).await;
        // Another login may have landed since; that one gets its own check.
        if active.key() != Some(key) {
            return None;
        }
        let label = self.label(app, key);
        let actives = BTreeMap::from([(app, active)]);
        let mut reads = self
            .read_usage(vec![(app, key.clone())], &actives, Freshness::Recent)
            .await;
        self.decided_on_reading(app);
        let Some(usage) = reads.get(&(app, key.clone())).and_then(Read::usage) else {
            self.debug(|| format!("{app}: {arrival}, usage for {label} is unknown"));
            return None;
        };
        let now = self.now();
        let mut check = None;
        if new_login::reads_others(&usage, auto_swap, saved_logins, now) {
            let (others, checked) = self.read_others(app, key, &actives).await;
            reads.extend(others);
            check = Some(checked);
        }
        let candidates = self.candidates(app, &reads);
        let Some(out) = new_login::decide(&candidates, key, auto_swap, self.settings.early_switch(), now) else {
            self.debug(|| format!("{app}: {arrival}, {label} has room ({usage})"));
            return None;
        };
        let back_at = out.back_at;
        let then = match out.then {
            Then::Stay(reason) => {
                self.log(&format!(
                    "{app}: {arrival}, {label} is out ({usage}), staying: {reason}"
                ));
                AfterOut::Stayed(reason)
            }
            Then::Switch(to) => {
                let to = to.key.clone();
                let why = format!("{arrival}, the active account is out ({usage})");
                let check = self.checked(app, check).await;
                match self.switch(check, Target::Saved(to), Trigger::UsageLimit, &why).await {
                    Ok(switched) => AfterOut::Switched {
                        to: switched.key,
                        warnings: switched.warnings,
                    },
                    Err(error) => {
                        let message = self.describe(&error);
                        self.log(&format!(
                            "{app}: the switch off {label}, which is out, failed: {message}"
                        ));
                        AfterOut::SwitchFailed { message }
                    }
                }
            }
        };
        Some(OutAtSignIn {
            key: key.clone(),
            back_at,
            then,
        })
    }
}
