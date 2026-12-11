//! Claude Code's login: `claudeAiOauth` and the Remote Control enrollment in its credential store (a
//! password-store item on macOS, else `~/.claude/.credentials.json`), and `oauthAccount` in
//! `~/.claude.json`. Every other key
//! in either place belongs to the machine and is kept.

pub(crate) mod cli;
pub(crate) mod remote;
pub(crate) mod sessions;

use std::path::PathBuf;

use hotswap_core::paths::CLAUDE_CREDENTIALS_FILE;
use hotswap_core::secret::Secret;
use hotswap_core::setup::Setup;
use hotswap_engine::login::part;
use hotswap_engine::ports::{LoginParts, PortError};
use serde_json::Value;

use crate::apps::AppFiles;
use crate::env::Env;
use crate::files::{self, Owner};
use crate::io_error;
use crate::json::{self, Object};
use crate::storage::password_store::{PasswordItem, PasswordStore};

pub(super) const KEYCHAIN_SERVICE: &str = "Claude Code-credentials";
/// The Keychain account Claude Code uses when the login name has other characters.
const FALLBACK_ACCOUNT: &str = "claude-code-user";
const OAUTH: &str = "claudeAiOauth";
const ACCOUNT: &str = "oauthAccount";
const ENROLLMENT: [&str; 2] = ["trustedDeviceToken", "trustedDeviceEnrolledAfterRefusalAtMs"];

pub(super) struct ClaudeCodeFiles {
    credentials: Credentials,
    claude_json: PathBuf,
}

/// Where Claude Code keeps its tokens.
enum Credentials {
    /// An item in the password store, on macOS.
    Item(PasswordItem),
    File(PathBuf),
}

impl ClaudeCodeFiles {
    pub(super) fn new(env: &Env, store: &PasswordStore) -> Self {
        let credentials = if cfg!(target_os = "macos") {
            Credentials::Item(store.security_tool_item(KEYCHAIN_SERVICE, keychain_account(env.user.as_deref())))
        } else {
            Credentials::File(env.claude_dir().join(CLAUDE_CREDENTIALS_FILE))
        };
        Self {
            credentials,
            claude_json: env.claude_json(),
        }
    }

    fn read_claude_json(&self) -> Result<Option<Object>, PortError> {
        json::read_object(&self.claude_json, "~/.claude.json")
    }

    /// Sets or removes `oauthAccount` in `~/.claude.json`, keeping the rest of the file.
    fn write_account(&self, account: Option<Value>) -> Result<(), PortError> {
        let mut config = match (self.read_claude_json()?, &account) {
            (Some(config), _) => config,
            (None, Some(_)) => Object::new(),
            (None, None) => return Ok(()),
        };
        match account {
            Some(account) => config.insert(ACCOUNT.to_owned(), account),
            None => config.remove(ACCOUNT),
        };
        files::write_atomic(&self.claude_json, &json::to_pretty_bytes(&config), Owner::App)
            .map_err(io_error("write ~/.claude.json"))
    }
}

/// Claude Code's Keychain account: the login name when it is plain enough.
pub(super) fn keychain_account(user: Option<&str>) -> &str {
    user.filter(|user| {
        !user.is_empty()
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    })
    .unwrap_or(FALLBACK_ACCOUNT)
}

impl Credentials {
    fn read(&self) -> Result<Option<Object>, PortError> {
        match self {
            Credentials::Item(item) => item
                .read()?
                .map(|secret| json::parse_object(secret.expose(), "Claude Code's password store item"))
                .transpose(),
            Credentials::File(path) => json::read_object(path, "Claude Code's credentials file"),
        }
    }

    fn write(&self, credentials: &Object) -> Result<(), PortError> {
        let bytes = Secret::new(json::to_bytes(credentials));
        match self {
            Credentials::Item(item) => item.write(bytes.expose()),
            Credentials::File(path) => {
                if let Some(folder) = path.parent() {
                    files::create_private_dir(folder).map_err(io_error("create ~/.claude"))?;
                }
                files::write_atomic(path, bytes.expose(), Owner::Private)
                    .map_err(io_error("write Claude Code's credentials file"))
            }
        }
    }
}

impl AppFiles for ClaudeCodeFiles {
    fn read_active(&self) -> Result<Option<LoginParts>, PortError> {
        let Some(credentials) = self.credentials.read()? else {
            return Ok(None);
        };
        let Some(oauth) = credentials.get(OAUTH) else {
            return Ok(None);
        };
        let mut login = LoginParts::new();
        login.insert(part::OAUTH, json::to_bytes(oauth));
        let enrollment: Object = ENROLLMENT
            .iter()
            .filter_map(|&key| Some((key.to_owned(), credentials.get(key)?.clone())))
            .collect();
        if !enrollment.is_empty() {
            login.insert(part::ENROLLMENT, json::to_bytes(&enrollment));
        }
        if let Some(account) = self.read_claude_json()?.as_ref().and_then(|config| config.get(ACCOUNT)) {
            login.insert(part::ACCOUNT, json::to_bytes(account));
        }
        Ok(Some(login))
    }

    fn write_active(&self, login: &LoginParts) -> Result<(), PortError> {
        let part = |name: &str| -> Result<Option<Value>, PortError> {
            login
                .get(name)
                .map(|bytes| {
                    serde_json::from_slice(bytes)
                        .map_err(|_| PortError::new(format!("the login's {name} part isn't JSON")))
                })
                .transpose()
        };
        let oauth = part(part::OAUTH)?.ok_or_else(|| PortError::new("the login has no oauth part"))?;
        let mut credentials = self.credentials.read()?.unwrap_or_default();
        credentials.insert(OAUTH.to_owned(), oauth);
        if let Some(Value::Object(enrollment)) = part(part::ENROLLMENT)? {
            for key in ENROLLMENT {
                if let Some(value) = enrollment.get(key) {
                    credentials.insert(key.to_owned(), value.clone());
                }
            }
        }
        self.credentials.write(&credentials)?;
        self.write_account(part(part::ACCOUNT)?)
    }

    fn clear(&self) -> Result<(), PortError> {
        if let Some(mut credentials) = self.credentials.read()?
            && credentials.remove(OAUTH).is_some()
        {
            self.credentials.write(&credentials)?;
        }
        self.write_account(None)
    }

    fn setup(&self) -> Result<Setup, PortError> {
        Ok(Setup::ClaudeCode)
    }

    fn watched_files(&self) -> Vec<PathBuf> {
        let mut files = vec![self.claude_json.clone()];
        if let Credentials::File(path) = &self.credentials {
            files.push(path.clone());
        }
        files
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use serde_json::json;

    use super::*;
    use crate::env::Folders;

    /// Claude Code's files with the tokens in the credentials file, as on Linux and Windows.
    fn slot(home: &Path) -> ClaudeCodeFiles {
        ClaudeCodeFiles {
            credentials: Credentials::File(credentials(home)),
            claude_json: home.join(".claude.json"),
        }
    }

    fn write_json(path: &Path, value: &Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn part(login: &LoginParts, name: &str) -> Value {
        serde_json::from_slice(login.get(name).unwrap()).unwrap()
    }

    fn credentials(home: &Path) -> PathBuf {
        home.join(".claude/.credentials.json")
    }

    #[test]
    fn the_keychain_account_is_the_login_name_when_it_is_plain() {
        assert_eq!(keychain_account(Some("sam.a_b-1")), "sam.a_b-1");
        assert_eq!(keychain_account(Some("first last")), FALLBACK_ACCOUNT);
        assert_eq!(keychain_account(Some("")), FALLBACK_ACCOUNT);
        assert_eq!(keychain_account(None), FALLBACK_ACCOUNT);
    }

    #[test]
    fn no_credentials_means_no_login() {
        let home = tempfile::tempdir().unwrap();
        assert!(slot(home.path()).read_active().unwrap().is_none());
        write_json(&credentials(home.path()), &json!({"mcpOAuth": {}}));
        assert!(slot(home.path()).read_active().unwrap().is_none());
    }

    #[test]
    fn the_login_is_read_from_the_credentials_and_claude_json() {
        let home = tempfile::tempdir().unwrap();
        let oauth = json!({"accessToken": "a", "refreshToken": "r", "refreshTokenExpiresAt": 1_800_000_000_000_i64});
        write_json(
            &credentials(home.path()),
            &json!({"claudeAiOauth": oauth, "mcpOAuth": {"x": 1}, "trustedDeviceToken": "dev"}),
        );
        let account = json!({"accountUuid": "u", "organizationUuid": "o"});
        write_json(
            &home.path().join(".claude.json"),
            &json!({"numStartups": 3, "oauthAccount": account}),
        );

        let login = slot(home.path()).read_active().unwrap().unwrap();

        assert_eq!(part(&login, part::OAUTH), oauth);
        assert_eq!(part(&login, part::ACCOUNT), account);
        assert_eq!(part(&login, part::ENROLLMENT), json!({"trustedDeviceToken": "dev"}));
    }

    #[test]
    fn writing_a_login_keeps_every_other_key() {
        let home = tempfile::tempdir().unwrap();
        write_json(
            &credentials(home.path()),
            &json!({"claudeAiOauth": {"accessToken": "old"}, "mcpOAuth": {"x": 1}, "trustedDeviceToken": "old-dev"}),
        );
        write_json(
            &home.path().join(".claude.json"),
            &json!({"zeta": 1, "oauthAccount": {"accountUuid": "old"}, "alpha": 2}),
        );
        let mut login = LoginParts::new();
        login.insert(part::OAUTH, json::to_bytes(&json!({"accessToken": "new"})));
        login.insert(part::ACCOUNT, json::to_bytes(&json!({"accountUuid": "new"})));
        login.insert(
            part::ENROLLMENT,
            json::to_bytes(&json!({"trustedDeviceToken": "new-dev"})),
        );

        slot(home.path()).write_active(&login).unwrap();

        assert_eq!(
            read_json(&credentials(home.path())),
            json!({"claudeAiOauth": {"accessToken": "new"}, "mcpOAuth": {"x": 1}, "trustedDeviceToken": "new-dev"})
        );
        let claude_json = fs::read_to_string(home.path().join(".claude.json")).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&claude_json).unwrap(),
            json!({"zeta": 1, "oauthAccount": {"accountUuid": "new"}, "alpha": 2})
        );
        assert!(
            claude_json.find("zeta") < claude_json.find("alpha"),
            "key order is kept"
        );
    }

    #[test]
    fn a_login_without_an_enrollment_leaves_the_current_one() {
        let home = tempfile::tempdir().unwrap();
        write_json(&credentials(home.path()), &json!({"trustedDeviceToken": "dev"}));
        let mut login = LoginParts::new();
        login.insert(part::OAUTH, json::to_bytes(&json!({"accessToken": "a"})));
        slot(home.path()).write_active(&login).unwrap();
        assert_eq!(read_json(&credentials(home.path()))["trustedDeviceToken"], "dev");
    }

    #[test]
    fn a_login_round_trips_through_the_files() {
        let home = tempfile::tempdir().unwrap();
        let slot = slot(home.path());
        let mut login = LoginParts::new();
        login.insert(
            part::OAUTH,
            json::to_bytes(&json!({"accessToken": "a", "scopes": ["s"]})),
        );
        login.insert(part::ACCOUNT, json::to_bytes(&json!({"accountUuid": "u"})));
        slot.write_active(&login).unwrap();
        assert!(slot.read_active().unwrap().unwrap().same_as(&login));
    }

    #[cfg(unix)]
    #[test]
    fn the_credentials_file_is_for_the_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let mut login = LoginParts::new();
        login.insert(part::OAUTH, json::to_bytes(&json!({"accessToken": "a"})));
        slot(home.path()).write_active(&login).unwrap();
        let mode = fs::metadata(credentials(home.path())).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn clearing_removes_the_tokens_and_account_only() {
        let home = tempfile::tempdir().unwrap();
        write_json(
            &credentials(home.path()),
            &json!({"claudeAiOauth": {"accessToken": "a"}, "mcpOAuth": {}}),
        );
        write_json(
            &home.path().join(".claude.json"),
            &json!({"oauthAccount": {}, "theme": "dark"}),
        );
        let slot = slot(home.path());
        slot.clear().unwrap();
        assert!(slot.read_active().unwrap().is_none());
        assert_eq!(read_json(&credentials(home.path())), json!({"mcpOAuth": {}}));
        assert_eq!(read_json(&home.path().join(".claude.json")), json!({"theme": "dark"}));
    }

    #[test]
    fn a_credentials_file_is_watched_too() {
        let home = Path::new("/h");
        assert_eq!(
            slot(home).watched_files(),
            [home.join(".claude.json"), home.join(".claude/.credentials.json")]
        );
    }

    #[test]
    fn the_tokens_are_a_password_store_item_on_macos_and_a_file_elsewhere() {
        let home = tempfile::tempdir().unwrap();
        let store = PasswordStore::new(&Folders::moved_to(home.path().join("hs")), true);
        let mut login = LoginParts::new();
        login.insert(part::OAUTH, json::to_bytes(&json!({"accessToken": "a"})));

        let env = Env {
            user: Some("someone".into()),
            ..Env::under(home.path())
        };
        ClaudeCodeFiles::new(&env, &store).write_active(&login).unwrap();

        let tokens = if cfg!(target_os = "macos") {
            home.path().join("hs/password-store/Claude Code-credentials/someone")
        } else {
            credentials(home.path())
        };
        assert_eq!(read_json(&tokens), json!({"claudeAiOauth": {"accessToken": "a"}}));
    }
}
