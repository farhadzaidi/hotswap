//! `accounts.verify`: the saved Claude Code logins filed under the wrong account, for `doctor`.

use hotswap_core::login::access_expired;
use hotswap_core::model::{AccountKey, App};

use crate::engine::Engine;
use crate::login::Login;
use crate::ports::Ports;

impl<P: Ports> Engine<P> {
    /// The saved Claude Code logins whose unexpired access token belongs to another account, as when a
    /// login was saved under the wrong one. It asks the service once per saved login.
    pub(crate) async fn verify(&mut self) -> Vec<AccountKey> {
        let keys: Vec<AccountKey> = self
            .state
            .logins(App::ClaudeCode)
            .map(|(saved, _)| saved.account.key.clone())
            .collect();
        let mut misfiled = Vec::new();
        for key in keys {
            if self.belongs_elsewhere(&key).await {
                misfiled.push(key);
            }
        }
        misfiled
    }

    async fn belongs_elsewhere(&mut self, key: &AccountKey) -> bool {
        let login = match self.load_saved(App::ClaudeCode, key).await {
            Ok(Some(Login::ClaudeCode(login))) => login,
            Ok(_) => return false,
            Err(error) => {
                self.log(&format!("claude-code: {}", self.describe(&error)));
                return false;
            }
        };
        if access_expired(App::ClaudeCode, login.expires_at, self.now()) {
            return false;
        }
        self.profile(&login.access_token)
            .await
            .is_some_and(|identity| &identity.key != key)
    }
}
