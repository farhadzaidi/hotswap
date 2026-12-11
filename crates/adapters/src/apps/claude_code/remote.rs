//! The remote config folder, its own login, and your own Claude Code files that setup mirrors into it.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use hotswap_core::model::SessionId;
use hotswap_core::paths::{CLAUDE_JSON_FILE, CLAUDE_SETTINGS_FILE};
use hotswap_core::remote::setup::{LINKED, LinkFacts, LinkState};
use hotswap_engine::ports::{PortError, RemoteConfig, YourFiles};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{KEYCHAIN_SERVICE, keychain_account};
use crate::env::Env;
use crate::json::{self, Object};
use crate::storage::password_store::{PasswordItem, PasswordStore};
use crate::{blocking, files, io_error};

/// The keys of `~/.claude.json` that setup copies. The rest, such as the account, stays out of the daemon.
const CONFIG_KEYS: [&str; 2] = ["projects", "mcpServers"];

pub struct RemoteFolders {
    home: PathBuf,
    /// `~/.claude`.
    yours: PathBuf,
    /// `~/.claude/settings.json`.
    your_settings: PathBuf,
    /// `~/.claude.json`.
    your_json: PathBuf,
    config: PathBuf,
    program: PathBuf,
    /// Where Claude Code keeps the remote config's login on macOS; elsewhere it is a file in the folder.
    login: Option<PasswordItem>,
}

impl RemoteFolders {
    pub(crate) fn new(env: &Env, passwords: &PasswordStore) -> Self {
        let config = env.folders.remote_config();
        let login = cfg!(target_os = "macos").then(|| {
            passwords.security_tool_item(&credentials_service(&config), keychain_account(env.user.as_deref()))
        });
        Self {
            yours: env.claude_dir(),
            your_settings: env.claude_settings(),
            your_json: env.claude_json(),
            home: env.home.clone(),
            config,
            program: env.install_path(),
            login,
        }
    }
}

/// The Keychain item Claude Code keeps a config folder's login in, apart from `~/.claude`'s: its service
/// adds the first 8 hex characters of the SHA-256 of the folder's path.
fn credentials_service(config: &Path) -> String {
    let digest = Sha256::digest(config.to_string_lossy().as_bytes());
    format!("{KEYCHAIN_SERVICE}-{}", crate::hex(&digest[..4]))
}

impl RemoteConfig for RemoteFolders {
    fn folder(&self) -> PathBuf {
        self.config.clone()
    }

    fn home(&self) -> PathBuf {
        self.home.clone()
    }

    fn yours(&self) -> PathBuf {
        self.yours.clone()
    }

    async fn is_folder(&self, path: &Path) -> bool {
        let path = path.to_owned();
        blocking(move || Ok(path.is_dir())).await.unwrap_or(false)
    }

    fn program(&self) -> PathBuf {
        self.program.clone()
    }

    async fn your_files(&self) -> Result<YourFiles, PortError> {
        let (settings, config) = (self.your_settings.clone(), self.your_json.clone());
        blocking(move || {
            let mut kept = Object::new();
            if let Some(mut config) = json::read_app_json(&config)? {
                for key in CONFIG_KEYS {
                    if let Some(value) = config.remove(key) {
                        kept.insert(key.to_owned(), value);
                    }
                }
            }
            Ok(YourFiles {
                settings: object_or_null(json::read_app_json(&settings)?),
                config: Value::Object(kept),
            })
        })
        .await
    }

    async fn settings(&self) -> Result<Value, PortError> {
        let path = self.config.join(CLAUDE_SETTINGS_FILE);
        blocking(move || Ok(object_or_null(json::read_app_json(&path)?))).await
    }

    async fn config(&self) -> Result<Value, PortError> {
        let path = self.config.join(CLAUDE_JSON_FILE);
        blocking(move || Ok(object_or_null(json::read_app_json(&path)?))).await
    }

    async fn write_settings(&self, settings: &Value) -> Result<(), PortError> {
        write(self.config.join(CLAUDE_SETTINGS_FILE), settings.clone()).await
    }

    async fn write_config(&self, config: &Value) -> Result<(), PortError> {
        write(self.config.join(CLAUDE_JSON_FILE), config.clone()).await
    }

    async fn links(&self) -> Result<Vec<LinkFacts>, PortError> {
        let (yours, config) = (self.yours.clone(), self.config.clone());
        blocking(move || {
            LINKED
                .into_iter()
                .map(|name| {
                    let target = yours.join(name);
                    Ok(LinkFacts {
                        name,
                        yours_exists: target.exists(),
                        remote: link_state(&config.join(name), &target)?,
                    })
                })
                .collect()
        })
        .await
    }

    async fn link(&self, name: &str, create_yours: bool) -> Result<(), PortError> {
        let target = self.yours.join(name);
        let link = self.config.join(name);
        let config = self.config.clone();
        blocking(move || {
            files::create_private_dir(&config).map_err(io_error("create the remote config"))?;
            if create_yours {
                fs::create_dir_all(&target).map_err(io_error("create your Claude Code folder"))?;
            }
            // Only a link is ever replaced; the rules leave the remote config's own entries alone.
            if is_link(&link, &target) {
                remove_link(&link)?;
            }
            make_link(&target, &link)
        })
        .await
    }

    async fn transcript(&self, session_id: &SessionId) -> Result<Option<PathBuf>, PortError> {
        let projects = self.yours.join("projects");
        let file = format!("{session_id}.jsonl");
        blocking(move || {
            let folders = match fs::read_dir(&projects) {
                Ok(folders) => folders,
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(io_error("list your conversations")(error)),
            };
            Ok(folders
                .filter_map(Result::ok)
                .map(|folder| folder.path().join(&file))
                .find(|path| path.is_file()))
        })
        .await
    }

    async fn append_to_transcript(&self, path: &Path, line: &str) -> Result<(), PortError> {
        let (path, line) = (path.to_owned(), format!("{line}\n"));
        blocking(move || {
            let mut file = OpenOptions::new()
                .append(true)
                .open(&path)
                .map_err(io_error("open a transcript"))?;
            file.write_all(line.as_bytes())
                .map_err(io_error("write to a transcript"))
        })
        .await
    }

    async fn forget_login(&self) -> Result<(), PortError> {
        let Some(login) = self.login.clone() else {
            return Ok(());
        };
        blocking(move || login.delete()).await
    }

    async fn remove(&self) -> Result<(), PortError> {
        let config = self.config.clone();
        blocking(move || match fs::remove_dir_all(&config) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(io_error("remove the remote config")(error)),
            _ => Ok(()),
        })
        .await
    }
}

fn object_or_null(object: Option<Object>) -> Value {
    object.map_or(Value::Null, Value::Object)
}

async fn write(path: PathBuf, value: Value) -> Result<(), PortError> {
    blocking(move || {
        let Value::Object(object) = value else {
            return Err(PortError::new("a Claude Code settings file must be a JSON object"));
        };
        json::write_app_json(&path, &object)
    })
    .await
}

/// What the remote config has at `link`, which should point at `target`.
fn link_state(link: &Path, target: &Path) -> Result<LinkState, PortError> {
    match fs::symlink_metadata(link) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(LinkState::Missing),
        Err(error) => Err(io_error("inspect the remote config")(error)),
        Ok(_) if links_to(link, target)? => Ok(LinkState::Linked),
        Ok(_) if is_link(link, target) => Ok(LinkState::OtherLink),
        Ok(_) => Ok(LinkState::Own),
    }
}

#[cfg(unix)]
fn links_to(link: &Path, target: &Path) -> Result<bool, PortError> {
    if !fs::symlink_metadata(link).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Ok(false);
    }
    let points_to = fs::read_link(link).map_err(io_error("read a link in the remote config"))?;
    Ok(points_to == target)
}

/// Whether the entry is a link hotswap may replace: a symbolic link.
#[cfg(unix)]
fn is_link(link: &Path, _target: &Path) -> bool {
    fs::symlink_metadata(link).is_ok_and(|meta| meta.file_type().is_symlink())
}

#[cfg(unix)]
fn remove_link(link: &Path) -> Result<(), PortError> {
    fs::remove_file(link).map_err(io_error("replace a link in the remote config"))
}

#[cfg(unix)]
fn make_link(target: &Path, link: &Path) -> Result<(), PortError> {
    std::os::unix::fs::symlink(target, link).map_err(io_error("link the remote config to yours"))
}

/// Windows needs a privilege for symbolic links, so a folder is linked with a directory junction, which
/// `fs::read_link` reads as a link, and a file with a hard link, which shares the file's identity.
#[cfg(windows)]
#[expect(clippy::unnecessary_wraps, reason = "it matches the Unix version, which can fail")]
fn links_to(link: &Path, target: &Path) -> Result<bool, PortError> {
    if target.is_dir() {
        return Ok(fs::read_link(link).is_ok_and(|points_to| same_path(&points_to, target)));
    }
    Ok(crate::system::file_id::same_file(link, target))
}

/// Whether the entry is a link hotswap may replace: a junction, or a hard link to a file of yours. A file
/// with only one link is the remote config's own.
#[cfg(windows)]
fn is_link(link: &Path, target: &Path) -> bool {
    if fs::read_link(link).is_ok() {
        return true;
    }
    target.is_file() && crate::system::file_id::link_count(link).is_some_and(|links| links > 1)
}

#[cfg(windows)]
fn remove_link(link: &Path) -> Result<(), PortError> {
    // A junction is a folder to remove, even one whose folder is gone; a hard link a file.
    let junction = fs::symlink_metadata(link).is_ok_and(|meta| {
        use std::os::windows::fs::FileTypeExt;
        meta.file_type().is_symlink_dir() || meta.is_dir()
    });
    let removed = if junction {
        fs::remove_dir(link)
    } else {
        fs::remove_file(link)
    };
    removed.map_err(io_error("replace a link in the remote config"))
}

#[cfg(windows)]
fn make_link(target: &Path, link: &Path) -> Result<(), PortError> {
    if target.is_dir() {
        // `cmd` would expand a `%` in a path as a variable, and link somewhere else.
        if [link, target].iter().any(|path| path.to_string_lossy().contains('%')) {
            return Err(PortError::new(format!(
                "couldn't link {} to {}: the path holds a %",
                link.display(),
                target.display()
            )));
        }
        let (link, target) = (link.as_os_str(), target.as_os_str());
        let made = crate::command::run("cmd", &["/c".as_ref(), "mklink".as_ref(), "/J".as_ref(), link, target]);
        made.map(drop)
    } else {
        fs::hard_link(target, link).map_err(io_error("link the remote config to yours"))
    }
}

/// Whether two paths name the same folder, as Windows compares them: without regard to case or a
/// `\\?\` prefix.
#[cfg(windows)]
fn same_path(a: &Path, b: &Path) -> bool {
    let plain = |path: &Path| {
        let text = path.to_string_lossy().to_lowercase();
        text.strip_prefix(r"\\?\").map_or(text.clone(), str::to_owned)
    };
    plain(a) == plain(b)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn folders(home: &Path) -> RemoteFolders {
        RemoteFolders::new(&Env::under(home), &PasswordStore::Files(home.join("store")))
    }

    #[tokio::test]
    async fn your_files_keep_only_what_setup_copies() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join(".claude")).unwrap();
        fs::write(
            home.path().join(".claude.json"),
            r#"{"oauthAccount": {"emailAddress": "me@x"}, "projects": {"/a": {}}, "mcpServers": {}}"#,
        )
        .unwrap();
        fs::write(home.path().join(".claude/settings.json"), r#"{"model": "opus"}"#).unwrap();
        let yours = folders(home.path()).your_files().await.unwrap();
        assert_eq!(yours.config, json!({"projects": {"/a": {}}, "mcpServers": {}}));
        assert_eq!(yours.settings, json!({"model": "opus"}));
    }

    #[tokio::test]
    async fn missing_files_read_as_null() {
        let home = tempfile::tempdir().unwrap();
        let remote = folders(home.path());
        assert_eq!(remote.settings().await.unwrap(), Value::Null);
        assert_eq!(remote.config().await.unwrap(), Value::Null);
        assert_eq!(remote.your_files().await.unwrap().settings, Value::Null);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_are_made_replaced_and_told_apart_from_own_entries() {
        let home = tempfile::tempdir().unwrap();
        let remote = folders(home.path());
        fs::create_dir_all(home.path().join(".claude/skills")).unwrap();
        fs::create_dir_all(remote.folder().join("agents")).unwrap();
        fs::create_dir_all(home.path().join(".claude/agents")).unwrap();

        remote.link("projects", true).await.unwrap();
        remote.link("skills", false).await.unwrap();
        let facts = remote.links().await.unwrap();
        let state = |name| facts.iter().find(|fact| fact.name == name).unwrap().remote;
        assert_eq!(state("projects"), LinkState::Linked);
        assert!(home.path().join(".claude/projects").is_dir());
        assert_eq!(state("skills"), LinkState::Linked);
        assert_eq!(state("agents"), LinkState::Own);
        assert_eq!(state("CLAUDE.md"), LinkState::Missing);

        fs::remove_file(remote.folder().join("skills")).unwrap();
        std::os::unix::fs::symlink("/elsewhere", remote.folder().join("skills")).unwrap();
        assert_eq!(
            remote
                .links()
                .await
                .unwrap()
                .iter()
                .find(|f| f.name == "skills")
                .unwrap()
                .remote,
            LinkState::OtherLink
        );
        remote.link("skills", false).await.unwrap();
        assert_eq!(
            fs::read_link(remote.folder().join("skills")).unwrap(),
            home.path().join(".claude/skills")
        );
    }

    #[tokio::test]
    async fn a_transcript_is_found_in_any_project_and_appended_to() {
        let home = tempfile::tempdir().unwrap();
        let remote = folders(home.path());
        let project = home.path().join(".claude/projects/-src-app");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("s1.jsonl"), "{}\n").unwrap();
        let path = remote.transcript(&"s1".into()).await.unwrap().unwrap();
        assert_eq!(path, project.join("s1.jsonl"));
        assert_eq!(remote.transcript(&"s2".into()).await.unwrap(), None);
        remote.append_to_transcript(&path, r#"{"type":"x"}"#).await.unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}\n{\"type\":\"x\"}\n");
    }

    #[tokio::test]
    async fn the_remote_config_files_are_written_in_their_folder() {
        let home = tempfile::tempdir().unwrap();
        let remote = folders(home.path());
        remote.write_config(&json!({"a": 1})).await.unwrap();
        assert_eq!(remote.config().await.unwrap(), json!({"a": 1}));
        assert!(remote.folder().starts_with(home.path().join("hs")));
        assert!(remote.write_settings(&json!([1])).await.is_err());
    }
}
