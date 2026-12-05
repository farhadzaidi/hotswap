//! Codex: its login in `$CODEX_HOME/auth.json`, where `config.toml` says to keep logins, running `codex`
//! commands, and the folders `codex login` signs in to.

pub(crate) mod commands;
pub(crate) mod sign_in;

use std::path::{Path, PathBuf};

use hotswap_core::paths::CODEX_AUTH_FILE;
use hotswap_core::setup::Setup;
use hotswap_engine::login::part;
use hotswap_engine::ports::{LoginParts, PortError};

use crate::apps::AppFiles;
use crate::files::{self, Owner};
use crate::io_error;

/// Codex's config, in its folder.
const CONFIG_FILE: &str = "config.toml";

pub(super) struct CodexFiles {
    home: PathBuf,
}

impl CodexFiles {
    pub(super) fn new(codex_home: &Path) -> Self {
        Self {
            home: codex_home.to_owned(),
        }
    }

    fn auth_json(&self) -> PathBuf {
        self.home.join(CODEX_AUTH_FILE)
    }
}

impl AppFiles for CodexFiles {
    fn read_active(&self) -> Result<Option<LoginParts>, PortError> {
        let auth = files::read_optional(&self.auth_json()).map_err(io_error("read Codex's auth.json"))?;
        Ok(auth.map(|auth| {
            let mut login = LoginParts::new();
            login.insert(part::AUTH, auth);
            login
        }))
    }

    fn write_active(&self, login: &LoginParts) -> Result<(), PortError> {
        let auth = login
            .get(part::AUTH)
            .ok_or_else(|| PortError::new("the login has no auth part"))?;
        files::create_private_dir(&self.home).map_err(io_error("create Codex's folder"))?;
        files::write_atomic(&self.auth_json(), auth, Owner::Private).map_err(io_error("write Codex's auth.json"))
    }

    fn clear(&self) -> Result<(), PortError> {
        files::remove_optional(&self.auth_json()).map_err(io_error("remove Codex's auth.json"))
    }

    fn setup(&self) -> Result<Setup, PortError> {
        Ok(Setup::Codex {
            credentials_store: codex_config(&self.home)?.credentials_store,
        })
    }

    fn watched_files(&self) -> Vec<PathBuf> {
        vec![self.auth_json()]
    }
}

/// What Codex's `config.toml` says about hotswap's setup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodexConfig {
    /// The top-level `cli_auth_credentials_store`.
    pub credentials_store: Option<String>,
    /// The keys of `[hooks.state]`, where Codex records the hooks it was allowed to run.
    pub hook_states: Vec<String>,
}

/// Reads `$CODEX_HOME/config.toml`; a missing file says nothing.
///
/// # Errors
///
/// Returns an error when the file can't be read or isn't valid TOML.
pub fn codex_config(codex_home: &Path) -> Result<CodexConfig, PortError> {
    let config = files::read_optional(&codex_home.join(CONFIG_FILE)).map_err(io_error("read Codex's config.toml"))?;
    let Some(table) = config.as_deref().map(parse_config).transpose()? else {
        return Ok(CodexConfig::default());
    };
    let hook_states = table
        .get("hooks")
        .and_then(|hooks| hooks.get("state"))
        .and_then(toml::Value::as_table)
        .map(|state| state.keys().cloned().collect())
        .unwrap_or_default();
    Ok(CodexConfig {
        credentials_store: top_level_store(&table),
        hook_states,
    })
}

fn parse_config(config: &[u8]) -> Result<toml::Table, PortError> {
    // The parser's messages quote the file, which may hold secrets of its own.
    let invalid = || PortError::new("Codex's config.toml isn't valid TOML");
    let text = std::str::from_utf8(config).map_err(|_| invalid())?;
    toml::from_str(text).map_err(|_| invalid())
}

/// The top-level `cli_auth_credentials_store`. A key inside a table doesn't count.
fn top_level_store(table: &toml::Table) -> Option<String> {
    table
        .get("cli_auth_credentials_store")
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn auth_json_is_the_login() {
        let home = tempfile::tempdir().unwrap();
        let slot = CodexFiles::new(home.path());
        assert!(slot.read_active().unwrap().is_none());
        fs::write(home.path().join("auth.json"), b"{\"auth_mode\":\"chatgpt\"}").unwrap();
        let login = slot.read_active().unwrap().unwrap();
        assert_eq!(login.get(part::AUTH).unwrap(), b"{\"auth_mode\":\"chatgpt\"}");
    }

    #[test]
    fn writing_a_login_creates_a_private_auth_json_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("codex");
        let slot = CodexFiles::new(&home);
        let mut login = LoginParts::new();
        login.insert(part::AUTH, b"{ \"tokens\": {} }\n".to_vec());
        slot.write_active(&login).unwrap();
        assert_eq!(fs::read(home.join("auth.json")).unwrap(), b"{ \"tokens\": {} }\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(home.join("auth.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        slot.clear().unwrap();
        assert!(slot.read_active().unwrap().is_none());
    }

    #[test]
    fn the_setup_says_where_config_toml_keeps_logins() {
        let home = tempfile::tempdir().unwrap();
        let slot = CodexFiles::new(home.path());
        assert_eq!(
            slot.setup().unwrap(),
            Setup::Codex {
                credentials_store: None
            }
        );
        fs::write(
            home.path().join("config.toml"),
            "cli_auth_credentials_store = 'keyring'\n",
        )
        .unwrap();
        assert_eq!(
            slot.setup().unwrap(),
            Setup::Codex {
                credentials_store: Some("keyring".into())
            }
        );
        fs::write(home.path().join("config.toml"), "cli_auth_credentials_store = ").unwrap();
        assert_eq!(
            slot.setup().unwrap_err().to_string(),
            "Codex's config.toml isn't valid TOML"
        );
    }

    #[test]
    fn the_credentials_store_is_read_from_the_top_level_only() {
        let read = |text: &str| top_level_store(&parse_config(text.as_bytes()).unwrap());
        assert_eq!(read("cli_auth_credentials_store = \"keyring\""), Some("keyring".into()));
        assert_eq!(read("cli_auth_credentials_store = 'keyring'"), Some("keyring".into()));
        assert_eq!(
            read("model = \"x\"\n[profiles.a]\ncli_auth_credentials_store = \"keyring\""),
            None
        );
        assert_eq!(read(""), None);
    }

    #[test]
    fn a_broken_config_toml_is_reported_without_its_text() {
        let error = parse_config(b"api_key = \"sk-secret").unwrap_err();
        assert!(!error.to_string().contains("sk-secret"));
    }

    #[test]
    fn the_config_names_the_hooks_codex_recorded_as_allowed() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(codex_config(home.path()).unwrap(), CodexConfig::default());
        fs::write(
            home.path().join("config.toml"),
            "cli_auth_credentials_store = \"file\"\n\n[hooks.state.\"/h/hooks.json:stop:0:0\"]\ntrusted_hash = \"x\"\n",
        )
        .unwrap();
        assert_eq!(
            codex_config(home.path()).unwrap(),
            CodexConfig {
                credentials_store: Some("file".into()),
                hook_states: vec!["/h/hooks.json:stop:0:0".into()],
            }
        );
    }
}
