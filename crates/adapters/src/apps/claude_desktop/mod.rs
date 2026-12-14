//! The Claude desktop app's login: the `oauth:` entries of its `config.json`, encrypted with Electron's
//! safe storage, and its whole `Cookies` database.
//!
//! A login keeps the `oauth:` entries twice: verbatim, so a restore puts back exactly what the app
//! wrote, and decrypted and merged into one object from each token's cache key to the token, so the
//! engine can read the tokens. Writing a login never re-encrypts anything.
//!
//! The app itself is controlled through its bundle alone.

mod cookies;
mod safe_storage;

use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use hotswap_core::setup::Setup;
use hotswap_engine::login::part;
use hotswap_engine::ports::{LoginParts, PortError, SlotFacts};
use serde_json::Value;

use self::safe_storage::SafeStorage;
use crate::apps::bundle::Bundle;
use crate::apps::{AppFiles, AppProgram};
use crate::files::{self, Owner};
use crate::io_error;
use crate::json::{self, Object};
use crate::storage::password_store::PasswordStore;

const OAUTH_PREFIX: &str = "oauth:";

pub(super) struct DesktopFiles {
    data: PathBuf,
    /// Where the app's safe-storage password is.
    store: PasswordStore,
    /// Where the settings say the app is, or `None` on an OS the app isn't made for.
    app: Option<PathBuf>,
}

impl DesktopFiles {
    pub(super) fn new(home: &Path, store: &PasswordStore, app: Option<PathBuf>) -> Self {
        Self {
            data: data_folder(home),
            store: store.clone(),
            app,
        }
    }

    fn config_json(&self) -> PathBuf {
        self.data.join("config.json")
    }

    fn cookies(&self) -> PathBuf {
        self.data.join("Cookies")
    }

    fn read_config(&self) -> Result<Option<Object>, PortError> {
        json::read_object(&self.config_json(), "the desktop app's config.json")
    }

    fn write_config(&self, config: &Object) -> Result<(), PortError> {
        let bytes = json::to_pretty_bytes(config).map_err(json::unwritable("the desktop app's config.json"))?;
        files::write_atomic(&self.config_json(), &bytes, Owner::App)
            .map_err(io_error("write the desktop app's config.json"))
    }

    /// The active login. `storage` is asked for only when there are tokens to decrypt.
    fn read(&self, storage: impl FnOnce() -> Result<SafeStorage, PortError>) -> Result<Option<LoginParts>, PortError> {
        let Some(config) = self.read_config()? else {
            return Ok(None);
        };
        if !config.keys().any(|key| key.starts_with(OAUTH_PREFIX)) {
            return Ok(None);
        }
        let mut login = LoginParts::new();
        login.insert(part::OAUTH, decrypt_tokens(&config, &storage()?)?);
        login.insert(
            part::OAUTH_ENTRIES,
            json::to_bytes(&Value::Object(oauth_entries(&config))).map_err(json::unwritable(part::OAUTH_ENTRIES))?,
        );
        if let Some(cookies) =
            files::read_optional(&self.cookies()).map_err(io_error("read the desktop app's cookies"))?
        {
            login.insert(part::COOKIES, cookies);
        }
        Ok(Some(login))
    }

    fn write(&self, login: &LoginParts) -> Result<(), PortError> {
        let missing = |name: &str| PortError::new(format!("the login has no {name} part"));
        let entries = login
            .get(part::OAUTH_ENTRIES)
            .ok_or_else(|| missing(part::OAUTH_ENTRIES))?;
        let entries = json::parse_object(entries, part::OAUTH_ENTRIES)?;
        let cookies = login.get(part::COOKIES).ok_or_else(|| missing(part::COOKIES))?;
        let mut config = self.read_config()?.unwrap_or_default();
        remove_tokens(&mut config);
        config.extend(entries.into_iter().filter(|(name, _)| name.starts_with(OAUTH_PREFIX)));
        files::create_private_dir(&self.data).map_err(io_error("create the desktop app's folder"))?;
        // A journal left beside the new database would be rolled back into it.
        files::remove_optional(&self.data.join("Cookies-journal")).map_err(io_error("remove Cookies-journal"))?;
        files::write_atomic(&self.cookies(), cookies, Owner::App)
            .map_err(io_error("write the desktop app's cookies"))?;
        self.write_config(&config)
    }
}

/// Where Electron keeps an app's data by default.
fn data_folder(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Claude")
    } else if cfg!(windows) {
        home.join("AppData/Roaming/Claude")
    } else {
        home.join(".config/Claude")
    }
}

impl AppFiles for DesktopFiles {
    fn read_active(&self) -> Result<Option<LoginParts>, PortError> {
        self.read(|| safe_storage(&self.store))
    }

    fn write_active(&self, login: &LoginParts) -> Result<(), PortError> {
        self.write(login)
    }

    fn clear(&self) -> Result<(), PortError> {
        if let Some(mut config) = self.read_config()?
            && remove_tokens(&mut config)
        {
            self.write_config(&config)?;
        }
        if self.cookies().exists() {
            cookies::remove_claude_ai(&self.cookies())?;
        }
        Ok(())
    }

    fn facts(&self) -> Result<SlotFacts, PortError> {
        let cookies = self.cookies();
        Ok(SlotFacts {
            chat_session: Some(cookies.exists() && cookies::has_session_key(&cookies)?),
        })
    }

    fn setup(&self) -> Result<Setup, PortError> {
        Ok(setup(self.app.as_deref()))
    }

    fn watched_files(&self) -> Vec<PathBuf> {
        vec![self.config_json(), self.cookies()]
    }
}

/// The app's safe-storage key, from its password-store password. The first read from the Keychain asks
/// the user to allow it.
fn safe_storage(store: &PasswordStore) -> Result<SafeStorage, PortError> {
    // Only the macOS app keeps its password this way.
    if !cfg!(target_os = "macos") {
        return Err(crate::unsupported("the Claude desktop app's safe storage"));
    }
    let password = store
        .item("Claude Safe Storage", "Claude Key")
        .read()?
        .ok_or_else(|| PortError::new("the password store has no Claude Safe Storage password"))?;
    Ok(SafeStorage::from_password(password.expose()))
}

/// The decrypted `oauth:` entries, merged into one JSON object.
fn decrypt_tokens(config: &Object, storage: &SafeStorage) -> Result<Vec<u8>, PortError> {
    let malformed = |name: &str| PortError::new(format!("the desktop app's {name} entry is malformed"));
    let mut tokens = Object::new();
    for (name, value) in config.iter().filter(|(name, _)| name.starts_with(OAUTH_PREFIX)) {
        let sealed = value
            .as_str()
            .and_then(|text| BASE64.decode(text).ok())
            .ok_or_else(|| malformed(name))?;
        let plain = storage.decrypt(&sealed)?;
        tokens.extend(json::parse_object(plain.expose(), name)?);
    }
    json::to_bytes(&tokens).map_err(json::unwritable("the desktop app's tokens"))
}

/// The `oauth:` entries as the app stored them.
fn oauth_entries(config: &Object) -> Object {
    config
        .iter()
        .filter(|(name, _)| name.starts_with(OAUTH_PREFIX))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// Removes the `oauth:` entries. Returns whether there were any.
fn remove_tokens(config: &mut Object) -> bool {
    let before = config.len();
    config.retain(|name, _| !name.starts_with(OAUTH_PREFIX));
    config.len() != before
}

/// The app's setup: where the settings say it is, or `None` on an OS it isn't made for, and whether it is
/// there. Looking needs nothing but the path, so a command judges it as the daemon does.
pub(crate) fn setup(app: Option<&Path>) -> Setup {
    Setup::ClaudeDesktop {
        path: app.map(|app| app.display().to_string()),
        installed: app.is_some_and(Path::exists),
    }
}

/// Where the app is when the settings don't say. Only the macOS app's place is known so far, and the app
/// isn't made for Linux.
pub(crate) fn default_app() -> Option<PathBuf> {
    cfg!(target_os = "macos").then(|| PathBuf::from("/Applications/Claude.app"))
}

/// The app's bundle. The app runs nothing else that hotswap controls.
pub(super) struct DesktopApp(Bundle);

impl DesktopApp {
    pub(super) fn new(bundle: Option<PathBuf>) -> Self {
        Self(Bundle::new(bundle))
    }
}

impl AppProgram for DesktopApp {
    fn bundle(&self) -> &Bundle {
        &self.0
    }

    fn restart_daemon(&self) -> Result<(), PortError> {
        Ok(())
    }

    fn continue_thread(&self, _thread: &str, _message: &str) -> Result<(), PortError> {
        Err(PortError::new("only Codex continues threads"))
    }

    fn sign_in_command(&self) -> Result<PathBuf, PortError> {
        Err(PortError::new("the Claude desktop app signs in in the app"))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The app's files under `home`, with its safe-storage password in a folder store.
    fn desktop(home: &Path) -> DesktopFiles {
        DesktopFiles::new(home, &PasswordStore::Files(home.join("password-store")), None)
    }

    fn storage() -> SafeStorage {
        SafeStorage::from_password(b"password")
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_safe_storage_password_comes_from_the_password_store_the_settings_choose() {
        let home = tempfile::tempdir().unwrap();
        let slot = desktop(home.path());
        slot.store
            .item("Claude Safe Storage", "Claude Key")
            .write(b"password")
            .unwrap();
        std::fs::create_dir_all(&slot.data).unwrap();
        let config = json!({"oauth:tokenCache": sealed(&storage(), &json!({"acct:u|c:o:a": {"token": "t1"}}))});
        std::fs::write(slot.config_json(), json::to_bytes(&config).unwrap()).unwrap();

        let login = slot.read_active().unwrap().unwrap();

        let tokens: Value = serde_json::from_slice(login.get(part::OAUTH).unwrap()).unwrap();
        assert_eq!(tokens, json!({"acct:u|c:o:a": {"token": "t1"}}));
    }

    fn sealed(storage: &SafeStorage, value: &Value) -> Value {
        Value::String(BASE64.encode(storage.encrypt(&json::to_bytes(value).unwrap())))
    }

    #[test]
    fn the_oauth_entries_decrypt_into_one_object() {
        let storage = storage();
        let first = json!({"acct:u|c:o:a": {"token": "t1", "expiresAt": 1}});
        let second = json!({"acct:u|c:o:b": {"token": "t2", "scopes": ["user:profile"]}});
        let config: Object = [
            ("oauth:tokenCache".to_owned(), sealed(&storage, &first)),
            ("oauth:other".to_owned(), sealed(&storage, &second)),
            ("locale".to_owned(), json!("en")),
        ]
        .into_iter()
        .collect();

        let tokens: Value = serde_json::from_slice(&decrypt_tokens(&config, &storage).unwrap()).unwrap();

        assert_eq!(
            tokens,
            json!({"acct:u|c:o:a": {"token": "t1", "expiresAt": 1}, "acct:u|c:o:b": {"token": "t2", "scopes": ["user:profile"]}})
        );
    }

    #[test]
    fn a_login_round_trips_through_the_files_with_its_entries_verbatim_and_drops_the_journal() {
        let home = tempfile::tempdir().unwrap();
        let slot = desktop(home.path());
        std::fs::create_dir_all(&slot.data).unwrap();
        let first = sealed(&storage(), &json!({"acct:u|c:o:a": {"token": "t1"}}));
        let second = sealed(&storage(), &json!({"v2": {"shape": "the app's own"}}));
        let saved: Object = [
            ("locale".to_owned(), json!("en")),
            ("oauth:tokenCache".to_owned(), first.clone()),
            ("oauth:tokenCacheV2".to_owned(), second.clone()),
        ]
        .into_iter()
        .collect();
        std::fs::write(slot.config_json(), json::to_bytes(&Value::Object(saved)).unwrap()).unwrap();
        std::fs::write(slot.cookies(), b"sqlite bytes").unwrap();
        let login = slot.read(|| Ok(storage())).unwrap().unwrap();

        std::fs::write(slot.config_json(), b"{\"locale\":\"fr\",\"oauth:other\":\"djEw\"}").unwrap();
        std::fs::write(slot.data.join("Cookies-journal"), b"stale").unwrap();
        slot.write(&login).unwrap();

        let config: Value = serde_json::from_slice(&std::fs::read(slot.config_json()).unwrap()).unwrap();
        assert_eq!(
            config,
            json!({"locale": "fr", "oauth:tokenCache": first, "oauth:tokenCacheV2": second})
        );
        assert_eq!(std::fs::read(slot.cookies()).unwrap(), b"sqlite bytes");
        assert!(!slot.data.join("Cookies-journal").exists());
        assert!(slot.read(|| Ok(storage())).unwrap().unwrap().same_as(&login));
    }

    #[test]
    fn an_entry_that_is_not_base64_is_reported_by_name() {
        let config: Object = [("oauth:tokenCache".to_owned(), json!("%%%"))].into_iter().collect();
        let error = decrypt_tokens(&config, &storage()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the desktop app's oauth:tokenCache entry is malformed"
        );
    }

    #[test]
    fn without_oauth_entries_or_config_json_there_is_no_login() {
        let home = tempfile::tempdir().unwrap();
        let slot = desktop(home.path());
        assert!(slot.read_active().unwrap().is_none());
        std::fs::create_dir_all(&slot.data).unwrap();
        std::fs::write(slot.config_json(), b"{\"locale\":\"en\"}").unwrap();
        assert!(slot.read_active().unwrap().is_none());
    }

    #[test]
    fn clearing_removes_the_oauth_entries_and_claude_ai_cookies() {
        let home = tempfile::tempdir().unwrap();
        let slot = desktop(home.path());
        std::fs::create_dir_all(&slot.data).unwrap();
        std::fs::write(slot.config_json(), b"{\"oauth:tokenCache\":\"djEw\",\"locale\":\"en\"}").unwrap();
        cookies::tests::cookies_db(&slot.cookies(), &[(".claude.ai", "sessionKey"), (".example.com", "id")]);
        assert_eq!(slot.facts().unwrap().chat_session, Some(true));

        slot.clear().unwrap();

        let config: Value = serde_json::from_slice(&std::fs::read(slot.config_json()).unwrap()).unwrap();
        assert_eq!(config, json!({"locale": "en"}));
        assert_eq!(slot.facts().unwrap().chat_session, Some(false));
    }

    #[test]
    fn without_a_cookies_database_chat_is_signed_out() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(desktop(home.path()).facts().unwrap().chat_session, Some(false));
    }
}
