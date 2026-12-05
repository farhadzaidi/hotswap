//! The apps' active logins, written the way Claude Code and Codex write them, for fake accounts named by
//! handle. The tokens match the fake services (see [`crate::services`]).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use aes::Aes128;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD};
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeEncrypt, KeyIvInit};
use hotswap_core::paths::{CLAUDE_CREDENTIALS_FILE, CLAUDE_FOLDER, CLAUDE_JSON_FILE, CODEX_AUTH_FILE};
use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Map, Value, json};
use sha1::Sha1;

use crate::world::OPENAI_AUTH_CLAIM;

/// Claude Code's password-store service on macOS.
const CLAUDE_CODE_SERVICE: &str = "Claude Code-credentials";
/// The folder in hotswap's folder where `file_stores` keeps password-store items.
const PASSWORD_STORE_FOLDER: &str = "password-store";
/// Where Claude Code keeps its tokens in its credentials, and its account in `.claude.json`.
const CLAUDE_OAUTH_KEY: &str = "claudeAiOauth";
pub(crate) const CLAUDE_ACCOUNT_KEY: &str = "oauthAccount";
/// The desktop app's settings file, and the start of the names of its token entries in it.
const DESKTOP_CONFIG_FILE: &str = "config.json";
const DESKTOP_ENTRY_PREFIX: &str = "oauth:";
/// The desktop app's safe-storage password-store item, which `file_stores` keeps in hotswap's folder store.
const SAFE_STORAGE_SERVICE: &str = "Claude Safe Storage";
const SAFE_STORAGE_ACCOUNT: &str = "Claude Key";
/// The password the sandbox's desktop app encrypts its `oauth:` entries with.
const SAFE_STORAGE_PASSWORD: &[u8] = b"sandbox safe storage";
/// How long a fresh login's access token lasts.
const TOKEN_LIFETIME: SignedDuration = SignedDuration::from_hours(8);

/// The desktop app's safe storage on macOS: its format prefix, and its key's derivation and IV.
const SAFE_STORAGE_PREFIX: &[u8] = b"v10";
const SAFE_STORAGE_SALT: &[u8] = b"saltysalt";
const SAFE_STORAGE_ITERATIONS: u32 = 1003;
/// AES-128's key and block size, in bytes.
const SAFE_STORAGE_KEY_LEN: usize = 16;
const SAFE_STORAGE_IV: [u8; SAFE_STORAGE_KEY_LEN] = [b' '; SAFE_STORAGE_KEY_LEN];

/// A file only its owner may read and write.
#[cfg(unix)]
const OWNER_ONLY_FILE: u32 = 0o600;
/// A folder only its owner may open.
#[cfg(unix)]
const OWNER_ONLY_FOLDER: u32 = 0o700;

/// Where one throwaway machine's apps keep their logins.
#[derive(Debug, Clone)]
pub struct AppHomes {
    pub home: PathBuf,
    pub hotswap_home: PathBuf,
    pub codex_home: PathBuf,
    /// The login name, which names Claude Code's password-store item. Plain letters and digits only.
    pub user: String,
}

impl AppHomes {
    /// Where Claude Code keeps its tokens. On macOS that is a password-store item, which `file_stores`
    /// keeps in hotswap's folder store; elsewhere it is `~/.claude/.credentials.json`.
    pub fn claude_credentials(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.hotswap_home
                .join(PASSWORD_STORE_FOLDER)
                .join(CLAUDE_CODE_SERVICE)
                .join(&self.user)
        } else {
            self.home.join(CLAUDE_FOLDER).join(CLAUDE_CREDENTIALS_FILE)
        }
    }

    pub fn claude_json(&self) -> PathBuf {
        self.home.join(CLAUDE_JSON_FILE)
    }

    pub fn codex_auth(&self) -> PathBuf {
        self.codex_home.join(CODEX_AUTH_FILE)
    }

    /// Claude Code signs in: its tokens go to its credential store and its account to `~/.claude.json`.
    /// Every other key in either place stays.
    ///
    /// # Errors
    ///
    /// Returns an error when a file can't be read or written.
    pub fn claude_code_signs_in(&self, handle: &str, email: &str) -> io::Result<()> {
        edit_object(&self.claude_credentials(), |credentials| {
            credentials.insert(CLAUDE_OAUTH_KEY.into(), claude_oauth(handle));
        })?;
        edit_object(&self.claude_json(), |config| {
            config.insert(CLAUDE_ACCOUNT_KEY.into(), claude_account(handle, email));
        })
    }

    /// Claude Code's `/logout`: its tokens and account go, and the rest stays.
    ///
    /// # Errors
    ///
    /// Returns an error when a file can't be read or written.
    pub fn claude_code_signs_out(&self) -> io::Result<()> {
        edit_object(&self.claude_credentials(), |credentials| {
            credentials.remove(CLAUDE_OAUTH_KEY);
        })?;
        edit_object(&self.claude_json(), |config| {
            config.remove(CLAUDE_ACCOUNT_KEY);
        })
    }

    /// Codex signs in: `auth.json` holds the new login.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    pub fn codex_signs_in(&self, handle: &str, email: &str) -> io::Result<()> {
        write_private(&self.codex_auth(), codex_auth(handle, email).to_string().as_bytes())
    }

    /// Codex logs out: `auth.json` goes.
    ///
    /// # Errors
    ///
    /// Returns an error when the file exists and can't be removed.
    pub fn codex_signs_out(&self) -> io::Result<()> {
        match fs::remove_file(self.codex_auth()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Where the desktop app keeps its data.
    pub fn claude_desktop_data(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home.join("Library/Application Support/Claude")
        } else {
            self.home.join(".config/Claude")
        }
    }

    fn claude_desktop_cookies(&self) -> PathBuf {
        self.claude_desktop_data().join("Cookies")
    }

    /// The desktop app signs in: its tokens go into `config.json` as `oauth:` entries encrypted with its
    /// safe-storage password, and its cookies get a claude.ai session. Every other key and cookie stays.
    /// Returns the `oauth:` entries as written.
    ///
    /// # Errors
    ///
    /// Returns an error when a file can't be read or written.
    pub fn claude_desktop_signs_in(&self, handle: &str) -> io::Result<Map<String, Value>> {
        let password = self.safe_storage_password()?;
        let cache_key = format!("acct:u-{handle}|sandbox-desktop:o-{handle}:user:inference user:profile");
        let tokens = json!({cache_key.clone(): {
            "token": format!("a-{handle}"),
            "expiresAt": (Timestamp::now() + TOKEN_LIFETIME).as_millisecond(),
            "scopes": ["user:inference", "user:profile"],
        }});
        // An entry in a format hotswap doesn't read, which a switch must still restore as it was.
        let other = json!({"schema": 2, "cacheKey": cache_key});
        let entries: Map<String, Value> = [("oauth:tokenCache", tokens), ("oauth:tokenCacheV2", other)]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), Value::String(seal(&password, &value))))
            .collect();
        edit_object(&self.claude_desktop_data().join(DESKTOP_CONFIG_FILE), |config| {
            config.retain(|name, _| !name.starts_with(DESKTOP_ENTRY_PREFIX));
            config.extend(entries.clone());
        })?;
        self.set_chat_session(handle)?;
        Ok(entries)
    }

    /// The desktop app's chat signs out by itself: its claude.ai cookies go, and its tokens stay.
    ///
    /// # Errors
    ///
    /// Returns an error when the cookies can't be changed.
    pub fn claude_desktop_chat_signs_out(&self) -> io::Result<()> {
        let db = Connection::open_with_flags(self.claude_desktop_cookies(), OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(io::Error::other)?;
        db.execute("DELETE FROM cookies WHERE host_key = '.claude.ai'", [])
            .map(drop)
            .map_err(io::Error::other)
    }

    /// The desktop app's `oauth:` entries, as its `config.json` holds them.
    pub fn claude_desktop_entries(&self) -> Map<String, Value> {
        match read_json(&self.claude_desktop_data().join(DESKTOP_CONFIG_FILE)) {
            Some(Value::Object(config)) => config
                .into_iter()
                .filter(|(name, _)| name.starts_with(DESKTOP_ENTRY_PREFIX))
                .collect(),
            _ => Map::new(),
        }
    }

    /// The handle whose claude.ai session the desktop app's cookies hold.
    pub fn claude_desktop_chat(&self) -> Option<String> {
        let db = Connection::open_with_flags(self.claude_desktop_cookies(), OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let value: Option<String> = db
            .query_row(
                "SELECT value FROM cookies WHERE host_key = '.claude.ai' AND name = 'sessionKey'",
                [],
                |row| row.get(0),
            )
            .optional()
            .ok()?;
        value?.strip_prefix("sk-").map(str::to_owned)
    }

    /// The safe-storage password, made once.
    fn safe_storage_password(&self) -> io::Result<Vec<u8>> {
        let item = self
            .hotswap_home
            .join(PASSWORD_STORE_FOLDER)
            .join(SAFE_STORAGE_SERVICE)
            .join(SAFE_STORAGE_ACCOUNT);
        match fs::read(&item) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                write_private(&item, SAFE_STORAGE_PASSWORD)?;
                Ok(SAFE_STORAGE_PASSWORD.to_vec())
            }
            result => result,
        }
    }

    /// Replaces the claude.ai cookies with the account's session, in a Chromium-shaped `cookies` table.
    fn set_chat_session(&self, handle: &str) -> io::Result<()> {
        private_dir(&self.claude_desktop_data())?;
        let db = Connection::open(self.claude_desktop_cookies()).map_err(io::Error::other)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS cookies (host_key TEXT NOT NULL, name TEXT NOT NULL, value TEXT);
             DELETE FROM cookies WHERE host_key = '.claude.ai';",
        )
        .map_err(io::Error::other)?;
        db.execute(
            "INSERT INTO cookies VALUES ('.claude.ai', 'sessionKey', ?1)",
            [format!("sk-{handle}")],
        )
        .map(drop)
        .map_err(io::Error::other)
    }

    /// The handle of Claude Code's active login, by its access token.
    pub fn claude_code_active(&self) -> Option<String> {
        let credentials = read_json(&self.claude_credentials())?;
        credentials[CLAUDE_OAUTH_KEY]["accessToken"]
            .as_str()?
            .strip_prefix("a-")
            .map(str::to_owned)
    }

    /// The handle of Codex's active login, by its workspace.
    pub fn codex_active(&self) -> Option<String> {
        let auth = read_json(&self.codex_auth())?;
        auth["tokens"]["account_id"]
            .as_str()?
            .strip_prefix("w-")
            .map(str::to_owned)
    }
}

/// Claude Code's credentials holding only the account's tokens.
pub fn claude_credentials(handle: &str) -> Value {
    json!({ CLAUDE_OAUTH_KEY: claude_oauth(handle) })
}

fn claude_oauth(handle: &str) -> Value {
    json!({
        "accessToken": format!("a-{handle}"),
        "refreshToken": format!("r-{handle}"),
        "expiresAt": (Timestamp::now() + TOKEN_LIFETIME).as_millisecond(),
        "scopes": ["user:inference", "user:profile"],
    })
}

/// The account part of `~/.claude.json`.
pub fn claude_account(handle: &str, email: &str) -> Value {
    json!({
        "accountUuid": format!("u-{handle}"),
        "organizationUuid": format!("o-{handle}"),
        "emailAddress": email,
        "displayName": handle,
    })
}

/// Codex's `auth.json` for a ChatGPT login.
pub fn codex_auth(handle: &str, email: &str) -> Value {
    let expires = (Timestamp::now() + TOKEN_LIFETIME).as_second();
    json!({
        "auth_mode": "chatgpt",
        "tokens": {
            "id_token": jwt(&json!({
                "sub": format!("cu-{handle}"),
                "email": email,
                "exp": expires,
                OPENAI_AUTH_CLAIM: {
                    "chatgpt_user_id": format!("cu-{handle}"),
                    "chatgpt_account_id": format!("w-{handle}"),
                },
            })),
            "access_token": format!("ca-{handle}"),
            "refresh_token": format!("cr-{handle}"),
            "account_id": format!("w-{handle}"),
        },
    })
}

/// A token whose claims name the account, in a JWT's shape. Nothing checks the signature.
fn jwt(claims: &Value) -> String {
    let segment = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
    format!("{}.{}.sig", segment(&json!({"alg": "none"})), segment(claims))
}

/// A value sealed as the desktop app's safe storage does on macOS: `v10`, then AES-128-CBC with an IV of
/// 16 spaces under a PBKDF2-HMAC-SHA1 key, in base64.
fn seal(password: &[u8], value: &Value) -> String {
    let key =
        pbkdf2::pbkdf2_hmac_array::<Sha1, SAFE_STORAGE_KEY_LEN>(password, SAFE_STORAGE_SALT, SAFE_STORAGE_ITERATIONS);
    let ciphertext = cbc::Encryptor::<Aes128>::new(&key.into(), &SAFE_STORAGE_IV.into())
        .encrypt_padded_vec::<Pkcs7>(value.to_string().as_bytes());
    BASE64.encode([SAFE_STORAGE_PREFIX, &ciphertext].concat())
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Changes a JSON object file, creating it when it doesn't exist.
fn edit_object(path: &Path, change: impl FnOnce(&mut Map<String, Value>)) -> io::Result<()> {
    let mut object = match read_json(path) {
        Some(Value::Object(object)) => object,
        _ => Map::new(),
    };
    change(&mut object);
    write_private(path, Value::Object(object).to_string().as_bytes())
}

/// Writes a file only the user can read, through a temporary file and a rename as the apps do.
fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        private_dir(folder)?;
    }
    let temp = path.with_extension("new");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, OWNER_ONLY_FILE);
    let mut file = options.open(&temp)?;
    io::Write::write_all(&mut file, contents)?;
    fs::rename(temp, path)
}

/// Creates the folder and its parents, readable only by the user.
fn private_dir(folder: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, OWNER_ONLY_FOLDER);
    builder.create(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn homes(dir: &Path) -> AppHomes {
        AppHomes {
            home: dir.join("home"),
            hotswap_home: dir.join("hs"),
            codex_home: dir.join("home/.codex"),
            user: "tester".into(),
        }
    }

    #[test]
    fn a_jwt_carries_its_claims_in_url_safe_base64() {
        let token = jwt(&json!({"sub": "\u{ff}\u{fe}"}));
        let claims = token.split('.').nth(1).unwrap();
        assert_eq!(
            URL_SAFE_NO_PAD.decode(claims).unwrap(),
            "{\"sub\":\"\u{ff}\u{fe}\"}".as_bytes()
        );
    }

    #[test]
    fn sealing_matches_the_known_safe_storage_answer() {
        // The same known answer the desktop app's adapter decrypts, made with openssl.
        let sealed = BASE64.decode(seal(b"peanuts", &json!({"token": "sk-ant-1"}))).unwrap();
        let known = "e189ccc98c7aa173f8a535ae6590c957c1a467f814209345d709e10b97ba4af4";
        let known: Vec<u8> = (0..known.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&known[at..at + 2], 16).unwrap())
            .collect();
        assert_eq!(&sealed[..3], b"v10");
        assert_eq!(sealed[3..], known);
    }

    #[test]
    fn the_desktop_app_signs_in_with_sealed_entries_and_a_claude_ai_session() {
        let dir = tempfile::tempdir().unwrap();
        let homes = homes(dir.path());
        let config = homes.claude_desktop_data().join("config.json");
        write_private(&config, br#"{"locale":"en","oauth:old":"x"}"#).unwrap();

        let entries = homes.claude_desktop_signs_in("work").unwrap();
        homes.claude_desktop_signs_in("personal").unwrap();

        assert_eq!(homes.claude_desktop_chat().as_deref(), Some("personal"));
        let written = homes.claude_desktop_entries();
        assert_eq!(
            written.keys().collect::<Vec<_>>(),
            ["oauth:tokenCache", "oauth:tokenCacheV2"]
        );
        assert_ne!(written, entries);
        assert_eq!(read_json(&config).unwrap()["locale"], "en");

        homes.claude_desktop_chat_signs_out().unwrap();
        assert_eq!(homes.claude_desktop_chat(), None);
        assert_eq!(homes.claude_desktop_entries(), written);
    }

    #[test]
    fn signing_in_and_out_keeps_the_apps_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let homes = homes(dir.path());
        write_private(&homes.claude_json(), br#"{"theme":"dark"}"#).unwrap();
        homes.claude_code_signs_in("work", "work@example.com").unwrap();
        assert_eq!(homes.claude_code_active().as_deref(), Some("work"));
        homes.claude_code_signs_out().unwrap();
        assert_eq!(homes.claude_code_active(), None);
        assert_eq!(read_json(&homes.claude_json()).unwrap(), json!({"theme": "dark"}));
    }

    #[test]
    fn a_codex_login_names_its_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let homes = homes(dir.path());
        homes.codex_signs_in("work", "work@example.com").unwrap();
        assert_eq!(homes.codex_active().as_deref(), Some("work"));
        homes.codex_signs_out().unwrap();
        assert_eq!(homes.codex_active(), None);
    }
}
