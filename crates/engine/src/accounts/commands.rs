//! The handlers for the commands that change accounts. Each takes accounts by key, which `api` resolved,
//! and answers in the engine's own terms.

use std::collections::BTreeMap;

use hotswap_core::login::SaveReason;
use hotswap_core::model::{AccountKey, AccountName, App};
use hotswap_core::output::messages;
use hotswap_core::refusal::Refusal;
use hotswap_core::switching::codex;
use hotswap_core::switching::pick::{self, Candidate, Skip, Why};
use hotswap_core::usage::cache::Read;

use crate::accounts::switch::{Switched, Target};
use crate::accounts::usage::Reads;
use crate::answer::{Answer, Used};
use crate::engine::{Engine, EngineError};
use crate::notice::Trigger;
use crate::ports::{Ports, Processes, StoreFile, Vault};

impl<P: Ports> Engine<P> {
    pub(crate) async fn use_account(&mut self, app: App, key: &AccountKey) -> Result<Used, EngineError> {
        let active = self.save_active(app, SaveReason::Refresh).await?;
        if active.key() == Some(key) {
            return Ok(Used::AlreadyOn { app, key: key.clone() });
        }
        if self
            .state
            .login(app, key)
            .is_some_and(|saved| saved.meta.signed_out.is_some())
        {
            return Err(self.signed_out_refusal(app, key));
        }
        let check = self.check_runs(app).await;
        let switched = self
            .switch(check, Target::Saved(key.clone()), Trigger::Command, "use")
            .await?;
        Ok(self.switched_by_hand(app, switched, None).await)
    }

    pub(crate) async fn next(&mut self, app: App) -> Result<Used, EngineError> {
        let active = self.save_active(app, SaveReason::Refresh).await?;
        let keys: Vec<AccountKey> = self
            .state
            .logins(app)
            .map(|(saved, _)| saved.account.key.clone())
            .collect();
        if keys.len() < 2 {
            return Err(Refusal::TooFewAccounts { app, saved: keys.len() }.into());
        }
        let current = active.key().cloned();
        let actives = BTreeMap::from([(app, active)]);
        let (reads, check) = self
            .read_to_switch(app, keys.into_iter().map(|key| (app, key)).collect(), &actives)
            .await;
        let candidates = self.candidates(app, &reads);
        let now = self.now();
        let chosen = pick::choose(&candidates, current.as_ref(), self.settings.early_switch(), now)
            .map_err(|pick::TooFewAccounts| Refusal::TooFewAccounts {
                app,
                saved: candidates.len(),
            })?
            .map(|choice| (choice.login.key.clone(), choice.why));
        let Some((key, why)) = chosen else {
            let others: Vec<Candidate> = candidates
                .iter()
                .filter(|candidate| Some(&candidate.key) != current.as_ref())
                .cloned()
                .collect();
            return Err(Refusal::NoAccountWithRoom {
                app,
                skipped: self.named_skips(app, &candidates, current.as_ref()),
                first_back: pick::first_back(&others, now).map(|(_, at)| at),
            }
            .into());
        };
        let switched = self.switch(check, Target::Saved(key), Trigger::Command, "next").await?;
        Ok(self.switched_by_hand(app, switched, Some(why)).await)
    }

    /// What a switch by hand did. Codex sessions already running in a terminal keep the account they started
    /// with, which the switch says only while one runs; when that can't be told, it says so anyway.
    async fn switched_by_hand(&self, app: App, switched: Switched, picked: Option<Why>) -> Used {
        let sessions_stay = app == App::Codex
            && self
                .ports
                .processes()
                .any_running(codex::keeps_its_account)
                .await
                .unwrap_or(true);
        Used::Switched {
            app,
            from: switched.from,
            to: switched.key,
            picked,
            sessions_stay,
            warnings: switched.warnings,
        }
    }

    /// Renames the account for every app of its service. Everything else is keyed by the account, so it
    /// stays. Claude Code's approvals don't name accounts by hotswap's names, so a sync only fills in what
    /// they lack.
    pub(crate) async fn rename(&mut self, app: App, key: AccountKey, new: AccountName) -> Result<Answer, EngineError> {
        let service = app.service();
        if new.is_reserved() {
            return Err(Refusal::ReservedName { name: new }.into());
        }
        if self
            .state
            .named(service, &new)
            .is_some_and(|saved| saved.account.key != key)
        {
            return Err(Refusal::NameTaken { name: new }.into());
        }
        let saved = self
            .state
            .account_mut(service, &key)
            .ok_or_else(|| EngineError::missing("find the account"))?;
        let old = std::mem::replace(&mut saved.account.name, new.clone());
        let has_claude_code = saved.logins.contains_key(&App::ClaudeCode);
        // A name kept only in memory would go back at the next restart, after the client heard it changed.
        if let Err(error) = self.save(StoreFile::State) {
            if let Some(saved) = self.state.account_mut(service, &key) {
                saved.account.name = old;
            }
            return Err(error);
        }
        self.log(&format!("{service}: {}", messages::renamed(&old, &new)));
        if has_claude_code {
            self.approve_session_moves().await;
        }
        Ok(Answer::Renamed { app, key, old })
    }

    /// Forgets the app's saved login for the account, and the account once no login is left. The login the
    /// app uses stays; an absent app uses none, and what it left behind isn't read.
    pub(crate) async fn remove(&mut self, app: App, key: AccountKey) -> Result<Answer, EngineError> {
        let name = self
            .name(app, &key)
            .ok_or_else(|| EngineError::missing("find the account"))?;
        let absent = self
            .setup_problem(app, &[])
            .await
            .is_some_and(|problem| problem.means_absent());
        if !absent && self.save_active(app, SaveReason::Refresh).await?.key() == Some(&key) {
            return Err(Refusal::ActiveLogin { app, name }.into());
        }
        let service = app.service();
        let before = self.state.accounts.clone();
        if let Some(saved) = self.state.account_mut(service, &key) {
            saved.logins.remove(&app);
        }
        self.state
            .accounts
            .retain(|saved| saved.account.service != service || saved.account.key != key || !saved.logins.is_empty());
        // The state is saved before the login is deleted: a deleted login can't be put back, and a state
        // that still lists it would bring the account back after a restart with no login to switch to.
        // When either step fails the account stays, and the step's end saves it again.
        let deleted = match self.save(StoreFile::State) {
            Ok(()) => self
                .ports
                .vault()
                .delete(app, &key)
                .await
                .map_err(EngineError::port("remove the saved login")),
            Err(error) => Err(error),
        };
        if let Err(error) = deleted {
            self.state.accounts = before;
            return Err(error);
        }
        self.log(&messages::removed(app, &name));
        if app == App::ClaudeCode {
            self.forget_session_moves(key.clone()).await;
        }
        Ok(Answer::Removed { app, key, name })
    }

    /// Why account choice passes over each saved login but `current`, by the account's name, in saved order.
    pub(crate) fn named_skips(
        &self,
        app: App,
        candidates: &[Candidate],
        current: Option<&AccountKey>,
    ) -> Vec<(AccountName, Skip)> {
        pick::skipped(candidates, current, self.now())
            .into_iter()
            .filter_map(|(key, skip)| Some((self.name(app, key)?, skip)))
            .collect()
    }

    /// The app's saved logins as account choice sees them, in saved order. The other Claude app's account is
    /// the one it was last seen using, so a hook never reads that app's login.
    pub(crate) fn candidates(&self, app: App, reads: &Reads) -> Vec<Candidate> {
        let other_app = app
            .other_claude_app()
            .and_then(|other| self.state.app(other).last_active);
        self.state
            .logins(app)
            .map(|(saved, login)| {
                let key = saved.account.key.clone();
                Candidate {
                    signed_out: login.meta.signed_out.as_ref().map(|mark| mark.reason),
                    usage: reads.get(&(app, key.clone())).and_then(Read::usage),
                    other_app: other_app.as_ref() == Some(&key),
                    key,
                }
            })
            .collect()
    }
}
