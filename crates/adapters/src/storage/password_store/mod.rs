//! The password store: the OS's (the Keychain, Credential Manager, or the Secret Service), or a private
//! folder with one file per item, as on a machine that has none.

use std::path::{Path, PathBuf};

use hotswap_core::secret::Secret;
use hotswap_engine::ports::PortError;

use crate::env::Folders;
use crate::files::{self, Owner};
use crate::io_error;

#[cfg(target_os = "linux")]
mod secret_service;
/// Compiled everywhere, though only macOS has the command, so every OS checks it.
mod security_tool;
#[cfg(target_os = "linux")]
use secret_service as os;

/// The Keychain and Credential Manager open nothing when their store is made, so keyring's store, made
/// once per process, can't keep a failure the way a Secret Service connection could.
#[cfg(not(target_os = "linux"))]
mod os {
    pub(super) use keyring::{Entry, Error};

    /// The OS store's entry for an item.
    #[cfg_attr(test, expect(dead_code, reason = "unit tests never reach the real store"))]
    pub(super) fn entry(service: &str, account: &str) -> Result<Entry, Error> {
        Entry::new(service, account)
    }
}

/// The folder in hotswap's data folder that stands in for a password store.
const FOLDER: &str = "password-store";

/// Where password-store items live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordStore {
    /// The OS's password store.
    Os,
    /// A private folder holding each item in a file, `<service>/<account>`.
    Files(PathBuf),
}

impl PasswordStore {
    /// The store the settings choose: the folder with `file_stores`, else the OS's.
    pub fn new(folders: &Folders, file_stores: bool) -> Self {
        if file_stores { Self::files(folders) } else { Self::Os }
    }

    /// The folder in hotswap's data folder, which also holds the vault key where the OS has no store.
    pub(super) fn files(folders: &Folders) -> Self {
        Self::Files(folders.data.join(FOLDER))
    }

    pub(crate) fn item(&self, service: &str, account: &str) -> PasswordItem {
        PasswordItem {
            store: self.clone(),
            service: service.to_owned(),
            account: account.to_owned(),
            through_security_tool: false,
        }
    }

    /// An item kept through macOS's `security` command, as Claude Code keeps its login. The item trusts
    /// that command, whatever build of hotswap runs it, so the Keychain doesn't ask.
    pub(crate) fn security_tool_item(&self, service: &str, account: &str) -> PasswordItem {
        PasswordItem {
            through_security_tool: cfg!(target_os = "macos"),
            ..self.item(service, account)
        }
    }
}

/// One item in the password store.
#[derive(Debug, Clone)]
pub(crate) struct PasswordItem {
    store: PasswordStore,
    service: String,
    account: String,
    /// Whether the OS's store is reached through `security` rather than the Keychain's library.
    through_security_tool: bool,
}

impl PasswordItem {
    /// The item's secret, or `None` when there is no such item.
    pub(crate) fn read(&self) -> Result<Option<Secret<Vec<u8>>>, PortError> {
        match &self.store {
            PasswordStore::Os if self.through_security_tool => self.with_security_tool(security_tool::read),
            PasswordStore::Os => match self.os_entry().and_then(|entry| entry.get_secret()) {
                Ok(secret) => Ok(Some(Secret::new(secret))),
                Err(os::Error::NoEntry) => Ok(None),
                Err(error) => Err(describe(&error)),
            },
            PasswordStore::Files(folder) => Ok(files::read_optional(&self.file(folder)?)
                .map_err(io_error("read a password store item"))?
                .map(Secret::new)),
        }
    }

    /// Creates the item or replaces its secret.
    pub(crate) fn write(&self, secret: &[u8]) -> Result<(), PortError> {
        match &self.store {
            // A secret too long for `security` to take on standard input goes through the library, which
            // may ask, rather than in a process's arguments.
            PasswordStore::Os
                if self.through_security_tool
                    && self
                        .with_security_tool(|service, account| security_tool::write(service, account, secret))? =>
            {
                Ok(())
            }
            PasswordStore::Os => self
                .os_entry()
                .and_then(|entry| entry.set_secret(secret))
                .map_err(|error| describe(&error)),
            PasswordStore::Files(folder) => {
                let file = self.file(folder)?;
                if let Some(service) = file.parent() {
                    files::create_private_dir(service).map_err(io_error("create the password store folder"))?;
                }
                files::write_atomic(&file, secret, Owner::Private).map_err(io_error("write a password store item"))
            }
        }
    }

    /// Whether the item is a file in the folder store. The OS's store isn't asked, since that can prompt.
    pub(super) fn in_folder(&self) -> bool {
        match &self.store {
            PasswordStore::Os => false,
            PasswordStore::Files(folder) => self.file(folder).is_ok_and(|file| file.is_file()),
        }
    }

    /// Removes the item, if there is one, and in the folder store any folder it leaves empty. An OS store
    /// that isn't there or can't be reached holds no item, so there is nothing to remove; one that is there
    /// and refuses fails.
    pub(crate) fn delete(&self) -> Result<(), PortError> {
        match &self.store {
            PasswordStore::Os if self.through_security_tool => self.with_security_tool(security_tool::delete),
            PasswordStore::Os => match self.os_entry().and_then(|entry| entry.delete_credential()) {
                Ok(()) | Err(os::Error::NoEntry | os::Error::NoDefaultStore) => Ok(()),
                Err(error) => Err(describe(&error)),
            },
            PasswordStore::Files(folder) => {
                let file = self.file(folder)?;
                files::remove_optional(&file).map_err(io_error("remove a password store item"))?;
                for empty in file.ancestors().skip(1).take(2) {
                    remove_if_empty(empty)?;
                }
                Ok(())
            }
        }
    }

    /// The item's file in the folder store. The names are hotswap's or an app's own, never a path.
    fn file(&self, folder: &Path) -> Result<PathBuf, PortError> {
        let plain = |name: &str| !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', '\0']);
        if plain(&self.service) && plain(&self.account) {
            Ok(folder.join(&self.service).join(&self.account))
        } else {
            Err(PortError::new("a password store item's name can't name a file"))
        }
    }

    /// Runs `work` with `security`'s functions and the item's names.
    fn with_security_tool<T>(&self, work: impl FnOnce(&str, &str) -> Result<T, PortError>) -> Result<T, PortError> {
        // A unit test must never reach the user's real Keychain; this proves none does.
        #[cfg(test)]
        {
            let _ = work;
            panic!("a unit test reached the OS password store for {}", self.service);
        }
        #[cfg(not(test))]
        work(&self.service, &self.account)
    }

    fn os_entry(&self) -> Result<os::Entry, os::Error> {
        // A unit test must never reach the user's real password store; this proves none does.
        #[cfg(test)]
        panic!("a unit test reached the OS password store for {}", self.service);
        #[cfg(not(test))]
        os::entry(&self.service, &self.account)
    }
}

fn remove_if_empty(folder: &Path) -> Result<(), PortError> {
    files::remove_folder_if_empty(folder).map_err(io_error("remove the password store folder"))
}

/// A password-store error, without the secret some of them carry.
fn describe(error: &os::Error) -> PortError {
    use os::Error;
    PortError::new(match error {
        Error::NoDefaultStore => String::from("no password store is available"),
        Error::NoStorageAccess(cause) => format!("the password store refused access: {cause}"),
        Error::PlatformFailure(cause) => format!("the password store failed: {cause}"),
        Error::BadEncoding(_) | Error::BadDataFormat(..) => String::from("a password store item is malformed"),
        other => format!("the password store failed: {other}"),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn store(dir: &Path) -> PasswordStore {
        PasswordStore::new(&Folders::moved_to(dir.to_owned()), true)
    }

    #[test]
    fn file_stores_put_each_item_in_its_own_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let item = store(dir.path()).item("Claude Code-credentials", "someone");
        assert!(item.read().unwrap().is_none());
        item.write(b"{\"claudeAiOauth\":{}}").unwrap();
        let file = dir.path().join("password-store/Claude Code-credentials/someone");
        assert_eq!(fs::read(&file).unwrap(), b"{\"claudeAiOauth\":{}}");
        assert_eq!(item.read().unwrap().unwrap().expose(), b"{\"claudeAiOauth\":{}}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&file), 0o600);
            assert_eq!(mode(&dir.path().join("password-store")), 0o700);
        }
    }

    #[test]
    fn deleting_the_last_item_removes_the_folders_it_leaves_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        store.item("hotswap", "vault-key").write(b"k").unwrap();
        store.item("Claude Safe Storage", "Claude Key").write(b"p").unwrap();
        store.item("hotswap", "vault-key").delete().unwrap();
        assert!(!dir.path().join("password-store/hotswap").exists());
        store.item("Claude Safe Storage", "Claude Key").delete().unwrap();
        assert!(!dir.path().join("password-store").exists());
        store.item("hotswap", "vault-key").delete().unwrap();
    }

    #[test]
    fn a_name_that_is_a_path_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        for (service, account) in [("../x", "a"), ("s", "a/b"), ("", "a"), ("s", "..")] {
            assert!(
                store(dir.path()).item(service, account).write(b"x").is_err(),
                "{service} {account}"
            );
        }
    }

    #[test]
    fn the_os_store_is_chosen_without_file_stores() {
        assert_eq!(
            PasswordStore::new(&Folders::moved_to(PathBuf::from("/h")), false),
            PasswordStore::Os
        );
    }
}
