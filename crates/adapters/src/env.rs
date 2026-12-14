//! Where hotswap and the apps keep their files, read from the process environment once. Tests build an
//! [`Env`] of their own instead, so nothing they run reads or changes the real home folder.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use hotswap_core::paths::{
    CLAUDE_FOLDER, CLAUDE_JSON_FILE, CLAUDE_SETTINGS_FILE, CODEX_FOLDER, CODEX_HOME_VAR, HOTSWAP_HOME_VAR, LOCK_FILE,
    LOG_FILE, PATH_VAR, SETTINGS_FILE, SOCKET_FILE,
};
use hotswap_engine::ports::{PortError, SignInHomes};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::apps::codex::sign_in::CodexSignInHomes;
use crate::command::ProgramSearch;
use crate::storage::password_store::PasswordStore;
use crate::storage::store::FileStore;
use crate::storage::vault::FileVault;
use crate::{files, io_error};

/// What the adapters take from the environment.
#[derive(Debug, Clone)]
pub struct Env {
    /// The user's home folder, under which the apps keep their files.
    pub home: PathBuf,
    /// The login name, which names Claude Code's Keychain item, and on Windows the daemon's pipe and
    /// logon task.
    pub user: Option<String>,
    /// Codex's folder: `CODEX_HOME`, else `~/.codex`.
    pub codex_home: PathBuf,
    pub folders: Folders,
    /// `PATH`, which the background service carries so the daemon finds the same `codex` the user does.
    pub path: Option<OsString>,
    /// `PATHEXT`: on Windows, the extensions a program named without one is found by.
    pub pathext: Option<OsString>,
}

impl Env {
    /// Where this process looks for a program it is given by name.
    pub fn program_search(&self) -> ProgramSearch {
        ProgramSearch {
            path: self.path.clone(),
            pathext: self.pathext.clone(),
        }
    }
}

/// hotswap's own folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folders {
    /// Where `settings.json` lives.
    pub(crate) config: PathBuf,
    /// Where `state.json`, the vault, and the log live.
    pub data: PathBuf,
    /// `HOTSWAP_HOME`, when it moved both folders there.
    pub moved_to: Option<PathBuf>,
}

#[derive(Debug, Error)]
pub enum EnvError {
    #[error("couldn't find the home folder")]
    NoHome,
}

impl Env {
    /// The environment of this process.
    ///
    /// # Errors
    ///
    /// Returns an error when the home folder can't be found.
    pub fn from_process() -> Result<Self, EnvError> {
        let home = std::env::home_dir().ok_or(EnvError::NoHome)?;
        let folders = match var(HOTSWAP_HOME_VAR) {
            Some(dir) => Folders::moved_to(PathBuf::from(dir)),
            None => Folders::defaults(&home),
        };
        Ok(Self {
            user: var(if cfg!(windows) { "USERNAME" } else { "USER" }).and_then(|user| user.into_string().ok()),
            codex_home: var(CODEX_HOME_VAR).map_or_else(|| home.join(CODEX_FOLDER), PathBuf::from),
            folders,
            path: var(PATH_VAR),
            pathext: var(PATHEXT_VAR),
            home,
        })
    }
}

/// The variable that lists, on Windows, the extensions a program is found by.
const PATHEXT_VAR: &str = "PATHEXT";

/// The name of hotswap's folders inside the OS's own app folders.
pub(crate) const APP_FOLDER: &str = "hotswap";

impl Env {
    /// Claude Code's own folder, `~/.claude`.
    pub fn claude_dir(&self) -> PathBuf {
        self.home.join(CLAUDE_FOLDER)
    }

    /// Claude Code's `~/.claude.json`, beside its folder.
    pub fn claude_json(&self) -> PathBuf {
        self.home.join(CLAUDE_JSON_FILE)
    }

    /// Claude Code's `settings.json`, which holds its hooks.
    pub fn claude_settings(&self) -> PathBuf {
        self.claude_dir().join(CLAUDE_SETTINGS_FILE)
    }

    /// Codex's `hooks.json`.
    pub fn codex_hooks(&self) -> PathBuf {
        self.codex_home.join("hooks.json")
    }

    /// The path with the home folder shown as `~`.
    pub fn tilde(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) => Path::new("~").join(rest).display().to_string(),
            Err(_) => path.display().to_string(),
        }
    }
}

#[cfg(test)]
impl Env {
    /// An environment under `home`, with hotswap's folders moved to `home/hs`.
    pub(crate) fn under(home: &Path) -> Self {
        Self {
            home: home.to_owned(),
            user: None,
            codex_home: home.join(".codex"),
            folders: Folders::moved_to(home.join("hs")),
            path: None,
            pathext: None,
        }
    }
}

/// `%LOCALAPPDATA%`, else its usual place under the home folder.
#[cfg(windows)]
pub(crate) fn local_app_data(home: &Path) -> PathBuf {
    var("LOCALAPPDATA").map_or_else(|| home.join("AppData").join("Local"), PathBuf::from)
}

impl Folders {
    /// Both folders in `dir`, as `HOTSWAP_HOME` puts them.
    pub fn moved_to(dir: PathBuf) -> Self {
        Self {
            config: dir.clone(),
            data: dir.clone(),
            moved_to: Some(dir),
        }
    }

    /// The OS's usual folders under `home`.
    pub fn defaults(home: &Path) -> Self {
        #[cfg(target_os = "macos")]
        let (config, data) = {
            let support = home.join("Library/Application Support/hotswap");
            (support.clone(), support)
        };
        #[cfg(windows)]
        let (config, data) = (
            var("APPDATA")
                .map_or_else(|| home.join("AppData").join("Roaming"), PathBuf::from)
                .join(APP_FOLDER),
            local_app_data(home).join(APP_FOLDER),
        );
        #[cfg(not(any(target_os = "macos", windows)))]
        let (config, data) = (home.join(".config/hotswap"), home.join(".local/share/hotswap"));
        Self {
            config,
            data,
            moved_to: None,
        }
    }

    /// The daemon's log.
    pub fn log(&self) -> PathBuf {
        self.data.join(LOG_FILE)
    }

    /// hotswap's `settings.json`.
    pub fn settings(&self) -> PathBuf {
        self.config.join(SETTINGS_FILE)
    }

    /// For a moved home, a short hash of its path, which tells this home's daemon and vault key apart
    /// from every other home's.
    pub fn home_tag(&self) -> Option<String> {
        let home = self.moved_to.as_ref()?;
        Some(crate::hex(&Sha256::digest(home.as_os_str().as_encoded_bytes())[..8]))
    }

    /// Takes the lock that makes its holder these folders' only daemon, or `None` when a daemon holds it.
    /// The OS drops the lock when the process ends, however it ends.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder or the lock file can't be made, or the lock can't be asked for.
    pub fn lock_daemon(&self) -> Result<Option<fs::File>, PortError> {
        files::create_private_dir(&self.data).map_err(io_error("create hotswap's folder"))?;
        let mut options = fs::OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, files::mode::OWNER_ONLY_FILE);
        let file = options
            .open(self.data.join(LOCK_FILE))
            .map_err(io_error("open hotswap.lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(error)) => Err(io_error("lock hotswap.lock")(error)),
        }
    }

    /// Removes hotswap's files from both folders, then each folder once it is empty. A folder that holds
    /// anything else is kept. Deletes nothing while a daemon runs, since the daemon owns these files.
    /// Returns where each link in the vault led, which is left alone.
    ///
    /// # Errors
    ///
    /// Returns an error when a daemon runs, or a file or folder can't be removed.
    pub fn purge(&self, store: &PasswordStore) -> Result<Vec<PathBuf>, PortError> {
        // Held until the files are gone, so a daemon that starts meanwhile finds it taken and leaves
        // instead of using files as they go.
        let Some(lock) = self.lock_daemon()? else {
            return Err(PortError::new(
                "a hotswap daemon is running, so nothing was deleted; run the command again",
            ));
        };
        let left_alone = FileVault::new(self, store).purge()?;
        FileStore::new(self).remove_all()?;
        CodexSignInHomes::new(self).remove_all()?;
        // The lock file goes last: once it is unlinked, another daemon can lock a new one at the same path
        // even while this one is held, so it protects nothing after that.
        for name in [SOCKET_FILE, LOCK_FILE] {
            files::remove_optional(&self.data.join(name)).map_err(io_error("remove a file"))?;
        }
        // Closed before the folder goes, which can't while a file in it is open.
        drop(lock);
        for folder in [&self.data, &self.config] {
            files::remove_folder_if_empty(folder).map_err(io_error("remove hotswap's folder"))?;
        }
        Ok(left_alone)
    }
}

/// A variable that is set and not empty.
fn var(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotswap_home_holds_both_folders() {
        let folders = Folders::moved_to(PathBuf::from("/tmp/hs"));
        assert_eq!(folders.config, PathBuf::from("/tmp/hs"));
        assert_eq!(folders.data, PathBuf::from("/tmp/hs"));
        assert_eq!(folders.moved_to, Some(PathBuf::from("/tmp/hs")));
    }

    /// Runs `check` in a test process of its own, where no other test runs. A lock on `hotswap.lock` belongs
    /// to the open file, and a process another test starts meanwhile holds a copy of every open file until
    /// its program is loaded, so in the shared test process a lock let go of can stay held a moment longer.
    fn in_own_process(check: impl FnOnce()) {
        const ALONE: &str = "HOTSWAP_ENV_TEST_ALONE";
        if std::env::var_os(ALONE).is_some() {
            check();
            return;
        }
        let test = std::thread::current().name().unwrap().to_owned();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--include-ignored", "--test-threads=1"])
            .env(ALONE, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn left_in(folder: &Path) -> Vec<OsString> {
        fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect()
    }

    #[tokio::test]
    async fn purge_removes_hotswaps_files_and_keeps_a_folder_that_holds_anything_else() {
        use hotswap_core::model::{AccountKey, App};
        use hotswap_engine::ports::{LoginParts, Vault};

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("hs");
        let folders = Folders::moved_to(home.clone());
        let store = PasswordStore::new(&folders, true);
        let mut login = LoginParts::new();
        login.insert("auth", b"{}".to_vec());
        FileVault::new(&folders, &store)
            .put(App::Codex, &AccountKey::new("u", "o"), &login)
            .await
            .unwrap();
        for name in [
            "settings.json",
            "state.json",
            "hotswap.log",
            "hotswap.log.1",
            "hotswap.lock",
            "hotswap.sock",
        ] {
            fs::write(home.join(name), b"x").unwrap();
        }
        CodexSignInHomes::new(&folders).create().unwrap();
        folders.purge(&store).unwrap();
        assert!(!home.exists());

        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("settings.json"), b"{}").unwrap();
        fs::write(home.join("notes.txt"), b"mine").unwrap();
        folders.purge(&store).unwrap();
        assert_eq!(left_in(&home), ["notes.txt"]);
    }

    #[test]
    fn purge_deletes_nothing_while_a_daemon_holds_the_lock() {
        in_own_process(|| {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(purge_deletes_nothing_while_a_daemon_holds_the_lock_alone());
        });
    }

    async fn purge_deletes_nothing_while_a_daemon_holds_the_lock_alone() {
        use hotswap_core::model::{AccountKey, App};
        use hotswap_engine::ports::{LoginParts, Vault};

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("hs");
        let folders = Folders::moved_to(home.clone());
        let store = PasswordStore::new(&folders, true);
        let vault = FileVault::new(&folders, &store);
        let account = AccountKey::new("u", "o");
        let mut login = LoginParts::new();
        login.insert("auth", b"{}".to_vec());
        vault.put(App::Codex, &account, &login).await.unwrap();
        // As a daemon that is starting holds it, before its socket is there.
        let daemon = fs::File::create(home.join(LOCK_FILE)).unwrap();
        daemon.try_lock().unwrap();

        assert!(folders.purge(&store).is_err());
        assert!(vault.get(App::Codex, &account).await.unwrap().is_some());

        drop(daemon);
        folders.purge(&store).unwrap();
        assert!(!home.exists());
    }

    #[cfg(unix)]
    #[test]
    fn purge_keeps_the_lock_file_until_it_has_removed_the_socket() {
        in_own_process(|| {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("hs");
            let folders = Folders::moved_to(home.clone());
            let store = PasswordStore::new(&folders, true);
            // A directory where the socket belongs makes removing it fail.
            fs::create_dir_all(home.join("hotswap.sock")).unwrap();

            assert!(folders.purge(&store).is_err());

            assert!(home.join("hotswap.lock").is_file());
            assert!(folders.lock_daemon().unwrap().is_some());
        });
    }

    #[test]
    fn purge_keeps_the_apps_items_in_a_folder_store() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::moved_to(dir.path().join("hs"));
        let store = PasswordStore::new(&folders, true);
        store.item("Claude Code-credentials", "someone").write(b"{}").unwrap();
        folders.purge(&store).unwrap();
        assert_eq!(left_in(&folders.data), ["password-store"]);
        assert_eq!(
            left_in(&folders.data.join("password-store")),
            ["Claude Code-credentials"]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_macos_folders_are_in_application_support() {
        let folders = Folders::defaults(Path::new("/Users/u"));
        let support = PathBuf::from("/Users/u/Library/Application Support/hotswap");
        assert_eq!((folders.config, folders.data), (support.clone(), support));
        assert_eq!(folders.moved_to, None);
    }

    #[test]
    fn paths_under_home_are_shown_from_tilde() {
        let env = Env::under(Path::new("/Users/u"));
        let expected = if cfg!(windows) {
            r"~\.codex\hooks.json"
        } else {
            "~/.codex/hooks.json"
        };
        assert_eq!(env.tilde(&env.codex_hooks()), expected);
        assert_eq!(env.tilde(Path::new("/opt/x")), "/opt/x");
    }

    #[test]
    fn only_a_moved_home_has_a_tag_and_each_moved_home_its_own() {
        let tag = |dir: &str| Folders::moved_to(PathBuf::from(dir)).home_tag();
        assert_eq!(Folders::defaults(Path::new("/h")).home_tag(), None);
        assert_eq!(tag("/tmp/a").unwrap().len(), 16);
        assert_ne!(tag("/tmp/a"), tag("/tmp/b"));
        assert_eq!(tag("/tmp/a"), tag("/tmp/a"));
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_folders_are_under_the_app_data_folders() {
        let roaming = PathBuf::from(std::env::var_os("APPDATA").unwrap());
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        let folders = Folders::defaults(Path::new(r"C:\Users\u"));
        assert_eq!(folders.config, roaming.join("hotswap"));
        assert_eq!(folders.data, local.join("hotswap"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_linux_folders_follow_the_usual_layout() {
        let folders = Folders::defaults(Path::new("/home/u"));
        assert_eq!(folders.config, PathBuf::from("/home/u/.config/hotswap"));
        assert_eq!(folders.data, PathBuf::from("/home/u/.local/share/hotswap"));
    }
}
