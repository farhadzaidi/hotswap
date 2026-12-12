//! Claude Code's approved session moves between the saved `claude-code` accounts, kept in its
//! `~/.claude.json`, so its session-account check never stops a session that a switch moved.

use hotswap_core::model::{AccountKey, App};
use hotswap_core::setup::account_moves::{self, MoveAccount};
use serde_json::{Map, Value};

use crate::engine::Engine;
use crate::login::Login;
use crate::ports::{ClaudeConfig, ConfigUpdate, Ports};

impl<P: Ports> Engine<P> {
    /// Brings Claude Code's approved session moves up to the saved `claude-code` accounts, and drops those of
    /// the accounts removed since a sync last went through. A failure is logged and never fails what the sync
    /// runs for; the next sync tries again.
    pub(crate) async fn approve_session_moves(&mut self) {
        let saved = self.move_accounts().await;
        let removed: Vec<AccountKey> = self.state.pending_removals.iter().cloned().collect();
        let dropped = removed.clone();
        let change = Box::new(move |config: &Map<String, Value>| account_moves::with_moves(config, &saved, &removed));
        match self.ports.claude_config().update(change).await {
            Ok(update) => {
                if update == ConfigUpdate::Updated {
                    self.debug(|| {
                        String::from("claude-code: approved the session moves between saved accounts in ~/.claude.json")
                    });
                }
                for key in &dropped {
                    self.state.pending_removals.remove(key);
                }
            }
            Err(error) => self.log(&format!(
                "claude-code: couldn't approve session moves between saved accounts in ~/.claude.json ({error}); \
                 hotswap tries again at the next switch"
            )),
        }
    }

    /// Drops the approved moves between a removed `claude-code` account and the accounts still saved. The
    /// removal is remembered until a sync goes through.
    pub(crate) async fn forget_session_moves(&mut self, key: AccountKey) {
        self.state.pending_removals.insert(key);
        self.approve_session_moves().await;
    }

    /// The saved `claude-code` accounts, in saved order, with the organization's name their saved logins
    /// record.
    async fn move_accounts(&self) -> Vec<MoveAccount> {
        let saved: Vec<(AccountKey, Option<String>)> = self
            .state
            .logins(App::ClaudeCode)
            .map(|(saved, _)| (saved.account.key.clone(), saved.account.email.clone()))
            .collect();
        let mut accounts = Vec::with_capacity(saved.len());
        for (key, email) in saved {
            let organization_name = match self.load_saved(App::ClaudeCode, &key).await {
                Ok(Some(Login::ClaudeCode(login))) => login.organization_name(),
                Ok(_) => None,
                // The name only helps Claude Code's dialogs, so the account goes without it.
                Err(error) => {
                    self.debug(|| format!("claude-code: {}", self.describe(&error)));
                    None
                }
            };
            accounts.push(MoveAccount {
                key,
                email,
                organization_name,
            });
        }
        accounts
    }
}
