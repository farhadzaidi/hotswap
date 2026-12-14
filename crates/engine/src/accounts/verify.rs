//! `accounts.verify`: the saved Claude Code logins filed under the wrong account, for `doctor`.

use hotswap_core::login::access_expired;
use hotswap_core::model::{AccountKey, App};

use crate::engine::{Engine, EngineError};
use crate::login::Login;
use crate::ports::Ports;

impl<P: Ports> Engine<P> {
    /// The saved Claude Code logins whose unexpired access token belongs to another account, as when a
    /// login was saved under the wrong one. It asks the service once per saved login. A login that can't be
    /// read, is missing from the vault, or whose token Anthropic can't be asked about, fails the check:
    /// passing over it would report it as filed right without knowing.
    pub(crate) async fn verify(&mut self) -> Result<Vec<AccountKey>, EngineError> {
        let keys: Vec<AccountKey> = self
            .state
            .logins(App::ClaudeCode)
            .map(|(saved, _)| saved.account.key.clone())
            .collect();
        let mut misfiled = Vec::new();
        for key in keys {
            if self.belongs_elsewhere(&key).await? {
                misfiled.push(key);
            }
        }
        Ok(misfiled)
    }

    async fn belongs_elsewhere(&mut self, key: &AccountKey) -> Result<bool, EngineError> {
        let Login::ClaudeCode(login) = self
            .load_saved(App::ClaudeCode, key)
            .await?
            .ok_or_else(|| EngineError::missing("check the saved logins"))?
        else {
            return Ok(false);
        };
        if access_expired(App::ClaudeCode, login.expires_at, self.now()) {
            return Ok(false);
        }
        let identity = self
            .profile_or_unreachable(&login.access_token)
            .await
            .map_err(EngineError::call("check the saved logins"))?;
        Ok(identity.is_some_and(|identity| &identity.key != key))
    }
}
