//! Spending a banked reset: reading the account's resets fresh, choosing the reset, sending the one
//! request the app itself sends, and dropping the readings the spend made stale. What follows, as when an
//! account comes back, is `autoswap::room`'s.

use std::collections::BTreeMap;

use hotswap_core::login::SaveReason;
use hotswap_core::model::{AccountKey, App};
use hotswap_core::output::messages;
use hotswap_core::refusal::Refusal;
use hotswap_core::service::{CallError, spend_failure};
use hotswap_core::usage::cache::Read;
use hotswap_core::usage::resets::{SpendAnswer, Unspendable, Which};

use crate::accounts::usage::{Job, Uncallable, calling_login};
use crate::answer::{Answer, Spent};
use crate::engine::{Engine, EngineError};
use crate::login::Login;
use crate::notice::Notice;
use crate::ports::{Anthropic, OpenAi, Ports};

impl<P: Ports> Engine<P> {
    /// Spends one of the account's banked resets: the one `which` names, or of its kind the usable one that
    /// expires first. Nothing is sent unless a fresh reading shows such a reset that can be used now, and the
    /// request is never sent twice.
    pub(crate) async fn spend_reset(
        &mut self,
        app: App,
        key: AccountKey,
        which: &Which,
    ) -> Result<Answer, EngineError> {
        let name = self
            .name(app, &key)
            .ok_or_else(|| EngineError::missing("find the account"))?;
        let actives = BTreeMap::from([(app, self.save_active(app, SaveReason::Refresh).await?)]);
        let reads = self.read_usage(vec![(app, key.clone())], &actives, true).await;
        let reading = match reads.get(&(app, key.clone())) {
            Some(Read::Fresh(reading)) => Some(reading),
            Some(Read::Rejected) => return Err(self.signed_out_refusal(app, &key)),
            _ => None,
        };
        let Some((resets, usage)) = reading.and_then(|reading| Some((reading.resets.as_ref()?, reading.usage))) else {
            return Err(Refusal::ResetsUnknown { name }.into());
        };
        let banked = resets.as_of(usage.weekly.and_then(|weekly| weekly.resets_at), self.now());
        let reset = banked.pick(which).map_err(|unspendable| {
            let (name, asked, banked) = (name.clone(), which.clone(), Box::new(banked.clone()));
            match unspendable {
                Unspendable::NoResets => Refusal::NoResets { name },
                Unspendable::NoSuchReset => Refusal::NoSuchReset { name, asked, banked },
                Unspendable::NotUsable(blockers) => Refusal::ResetNotUsable {
                    name,
                    asked,
                    blockers,
                    banked,
                },
            }
        })?;

        let job = Job::new(app, key.clone(), actives.get(&app));
        let login = match calling_login(&*self.ports, &job).await {
            Ok(login) => login,
            // The fresh read just used this login, so it changed meanwhile.
            Err(Uncallable::NoUsableToken | Uncallable::Expired) => {
                return Err(Refusal::ResetsUnknown { name }.into());
            }
            Err(Uncallable::Failed(reason)) => {
                self.log(&format!("{app}: couldn't spend a reset on {name}: {reason}"));
                return Err(Refusal::ResetsUnknown { name }.into());
            }
        };
        let answer = self.send_spend(&key, &login, &reset.id).await;
        let (reset_id, kind) = (reset.id.clone(), reset.kind);
        let answer = answer.map_err(|error| {
            self.log(&format!(
                "{app}: the request to spend {reset_id} on {name} failed: {error}"
            ));
            Refusal::ResetFailed {
                app,
                name: name.clone(),
                failure: spend_failure(&error),
            }
        })?;
        let (cleared, windows_reset) = match answer {
            SpendAnswer::Spent { cleared, windows_reset } => (cleared, windows_reset),
            SpendAnswer::Refused { answer, reason } => {
                return Err(Refusal::ResetRefused { name, answer, reason }.into());
            }
        };
        self.log(&messages::reset_spent(app, &name, &reset_id));
        self.forget_readings(app, &key);
        self.read_usage(vec![(app, key.clone())], &actives, true).await;
        self.notify(Notice::ResetSpent {
            app,
            account: key.clone(),
            id: reset_id.clone(),
            kind,
        });
        let room_back = self.room_back(app, &key).await;
        Ok(Answer::ResetSpent(Spent {
            app,
            key,
            id: reset_id,
            kind,
            cleared,
            windows_reset,
            room_back,
        }))
    }

    /// The one request that spends the reset, as the app sends it.
    async fn send_spend(&self, key: &AccountKey, login: &Login, id: &str) -> Result<SpendAnswer, CallError> {
        let missing = |what: &str| CallError::BadAnswer(format!("the login names no {what}"));
        match login {
            Login::ClaudeCode(code) => {
                let organization = key.organization().ok_or_else(|| missing("organization"))?;
                self.ports
                    .anthropic()
                    .spend_reset(&code.access_token, organization, id)
                    .await
            }
            Login::Codex(codex) => {
                let workspace = codex.workspace.as_deref().ok_or_else(|| missing("workspace"))?;
                self.ports
                    .openai()
                    .spend_reset(&codex.access_token, workspace, id)
                    .await
            }
            Login::ClaudeDesktop(_) => Err(missing("app that spends resets")),
        }
    }

    /// Drops the account's readings in every app it is saved on, since the spend changed its usage. Any rate
    /// limit stays.
    fn forget_readings(&mut self, app: App, key: &AccountKey) {
        if let Some(saved) = self.state.account_mut(app.service(), key) {
            for login in saved.logins.values_mut() {
                login.usage.forget_reading();
            }
        }
    }
}

/// For a request that names no app, the app that spends resets and has the account saved, from the apps it is
/// saved for. `account` is how the request named it.
pub(crate) fn reset_app(saved_for: &[App], account: &str) -> Result<App, Refusal> {
    let spenders: Vec<App> = saved_for.iter().copied().filter(|&app| app.spends_resets()).collect();
    match (spenders.as_slice(), saved_for) {
        ([app], _) => Ok(*app),
        ([_, _, ..], _) => Err(Refusal::AmbiguousAccount {
            account: account.to_owned(),
        }),
        ([], [_, ..]) => Err(Refusal::DesktopResets),
        ([], []) => Err(Refusal::NoMatchingAccount {
            account: account.to_owned(),
        }),
    }
}
