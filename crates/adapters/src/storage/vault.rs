//! Saved logins: one encrypted file per part, `vault/<app>/<id>.<part>`, where `<id>` is a hash of the
//! account key so file names reveal no identity. The key lives in the password store, or in hotswap's own
//! folder store where the OS has none.
//!
//! A file is a 4-byte magic and version, a random 24-byte nonce, then the XChaCha20-Poly1305 ciphertext.
//! The additional data names the app, the account, and the part, so a file moved to another slot fails to
//! open.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hotswap_core::model::{AccountKey, App};
use hotswap_core::secret::Secret;
use hotswap_engine::ports::{LoginParts, PortError, Vault};
use sha2::{Digest, Sha256};

use crate::env::Folders;
use crate::files::{self, Owner};
use crate::storage::password_store::{PasswordItem, PasswordStore};
use crate::{blocking, hex, io_error};

/// "hsv" and format version 1.
const MAGIC: [u8; 4] = *b"hsv\x01";
const NONCE_LEN: usize = 24;
const KEY_LEN: usize = 32;
const KEY_SERVICE: &str = "hotswap";
const KEY_ACCOUNT: &str = "vault-key";
/// How many bytes of the account key's SHA-256 name its files: half, which is plenty to tell accounts apart.
const FILE_ID_LEN: usize = 16;

type Key = Arc<Secret<[u8; KEY_LEN]>>;

/// The password-store account for the vault key. Each `HOTSWAP_HOME` gets its own key.
fn key_account(folders: &Folders) -> String {
    match folders.home_tag() {
        Some(tag) => format!("{KEY_ACCOUNT}-{tag}"),
        None => KEY_ACCOUNT.to_owned(),
    }
}

pub struct FileVault(Arc<Inner>);

struct Inner {
    dir: PathBuf,
    /// The key in the password store the settings choose.
    key_item: PasswordItem,
    /// The key in hotswap's own folder store, where it goes when the OS has no password store.
    fallback_item: PasswordItem,
    /// Read once, so the password store is asked only once per run.
    key: Mutex<Option<Key>>,
}

impl FileVault {
    pub(crate) fn new(folders: &Folders, store: &PasswordStore) -> Self {
        let account = key_account(folders);
        Self(Arc::new(Inner {
            dir: folders.data.join("vault"),
            // Through `security` on macOS, so a rebuilt hotswap, whose own signature the Keychain sees as a
            // new program, reads it without asking.
            key_item: store.security_tool_item(KEY_SERVICE, &account),
            fallback_item: PasswordStore::files(folders).item(KEY_SERVICE, &account),
            key: Mutex::new(None),
        }))
    }

    /// Whether the key is in hotswap's folder store, where it goes when no OS password store is available
    /// or `file_stores` is on.
    pub fn key_in_folder_store(folders: &Folders) -> bool {
        PasswordStore::files(folders)
            .item(KEY_SERVICE, &key_account(folders))
            .in_folder()
    }

    /// Deletes the key, then every saved login. Only for when no daemon runs, since the daemon owns the
    /// vault. The key goes first: once it is gone, a saved login left behind can't be opened, and when it
    /// can't be deleted, everything stays, so running the purge again finishes the job. A vault or app folder
    /// that is a link is removed as a link and never followed, since what it leads to may hold the user's
    /// own files; returns where each such link led.
    ///
    /// # Errors
    ///
    /// Returns an error when the key or a saved login can't be removed.
    pub(crate) fn purge(&self) -> Result<Vec<PathBuf>, PortError> {
        self.0.key_item.delete()?;
        self.0.fallback_item.delete()?;
        remove_vault(&self.0.dir).map_err(io_error("remove the saved logins"))
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Inner) -> Result<T, PortError> + Send + 'static,
    ) -> Result<T, PortError> {
        let inner = Arc::clone(&self.0);
        blocking(move || work(&inner)).await
    }
}

impl Vault for FileVault {
    async fn get(&self, app: App, account: &AccountKey) -> Result<Option<LoginParts>, PortError> {
        let account = account.clone();
        self.run(move |vault| vault.get(app, &account)).await
    }

    async fn put(&self, app: App, account: &AccountKey, login: &LoginParts) -> Result<(), PortError> {
        let (account, login) = (account.clone(), login.clone());
        self.run(move |vault| vault.put(app, &account, &login)).await
    }

    async fn delete(&self, app: App, account: &AccountKey) -> Result<(), PortError> {
        let account = account.clone();
        self.run(move |vault| vault.delete(app, &account)).await
    }
}

impl Inner {
    fn get(&self, app: App, account: &AccountKey) -> Result<Option<LoginParts>, PortError> {
        let parts = self.part_files(app, account)?;
        if parts.is_empty() {
            return Ok(None);
        }
        let key = self.key()?;
        let mut login = LoginParts::new();
        for (part, path) in parts {
            let sealed = fs::read(&path).map_err(io_error("read a saved login"))?;
            let contents = open(&key, &additional_data(app, account, &part), &sealed)?;
            login.insert(part, contents);
        }
        Ok(Some(login))
    }

    fn put(&self, app: App, account: &AccountKey, login: &LoginParts) -> Result<(), PortError> {
        let key = self.key()?;
        let dir = self.dir.join(app.as_str());
        files::create_private_dir(&dir).map_err(io_error("create the vault folder"))?;
        let id = file_id(account);
        let mut written = BTreeSet::new();
        for (part, contents) in login.iter() {
            if !is_part_name(part) {
                return Err(PortError::new(format!("{part:?} can't name a saved login part")));
            }
            let sealed = seal(&key, &additional_data(app, account, part), contents)?;
            files::write_atomic(&dir.join(format!("{id}.{part}")), &sealed, Owner::Private)
                .map_err(io_error("save a login"))?;
            written.insert(part.to_owned());
        }
        // Parts the new login lacks would otherwise come back with it.
        for (part, path) in self.part_files(app, account)? {
            if !written.contains(&part) {
                files::remove_optional(&path).map_err(io_error("remove an old part of a saved login"))?;
            }
        }
        Ok(())
    }

    fn delete(&self, app: App, account: &AccountKey) -> Result<(), PortError> {
        for (_, path) in self.part_files(app, account)? {
            files::remove_optional(&path).map_err(io_error("remove a saved login"))?;
        }
        Ok(())
    }

    /// The saved login's part names and files.
    fn part_files(&self, app: App, account: &AccountKey) -> Result<Vec<(String, PathBuf)>, PortError> {
        let Some(entries) = list(&self.dir.join(app.as_str()))? else {
            return Ok(Vec::new());
        };
        let prefix = format!("{}.", file_id(account));
        let mut parts = Vec::new();
        for entry in entries {
            let entry = entry.map_err(io_error("list the vault"))?;
            let name = entry.file_name();
            if let Some(part) = name.to_str().and_then(|name| name.strip_prefix(&prefix))
                && is_part_name(part)
            {
                parts.push((part.to_owned(), entry.path()));
            }
        }
        Ok(parts)
    }

    /// Whether any app's folder holds a file. A vault that can't be listed is an error, not empty: a new
    /// key then would orphan whatever it holds.
    fn has_saved_logins(&self) -> Result<bool, PortError> {
        let Some(apps) = list(&self.dir)? else {
            return Ok(false);
        };
        for app in apps {
            let app = app.map_err(io_error("list the vault"))?;
            // Followed through a link, as reads are: logins they find must count here too.
            let is_dir = match fs::metadata(app.path()) {
                Ok(metadata) => metadata.is_dir(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(io_error("list the vault")(error)),
            };
            if !is_dir {
                continue;
            }
            if list(&app.path())?.is_some_and(|mut parts| parts.next().is_some()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn key(&self) -> Result<Key, PortError> {
        let mut cached = self.key.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = cached.as_ref() {
            return Ok(Arc::clone(key));
        }
        let key = Arc::new(self.load_key()?);
        *cached = Some(Arc::clone(&key));
        Ok(key)
    }

    fn load_key(&self) -> Result<Secret<[u8; KEY_LEN]>, PortError> {
        // A key that once went to the fallback is used from then on.
        if let Some(stored) = self.fallback_item.read()? {
            return key_from(stored.expose());
        }
        match self.key_item.read() {
            Ok(Some(stored)) => key_from(stored.expose()),
            // A store that hides the key, such as a locked or different Secret Service collection, looks
            // like one without it; a new key then would orphan the saved logins for good.
            Ok(None) if self.has_saved_logins()? => Err(PortError::new(
                "the password store has no vault key for the saved logins: unlock it, or run \
                 `hotswap uninstall --purge` to start over",
            )),
            Ok(None) => new_key_in(&self.key_item),
            // With nothing saved yet, keeping the key in the fallback loses nothing. With saved logins, a
            // new key would orphan them, so the failure stands, as it does when the vault can't be listed.
            Err(error) => match self.has_saved_logins() {
                Ok(false) => new_key_in(&self.fallback_item),
                Ok(true) | Err(_) => Err(error),
            },
        }
    }
}

/// The entries of the folder `dir`, or `None` when there is no such folder.
fn list(dir: &Path) -> Result<Option<fs::ReadDir>, PortError> {
    match fs::read_dir(dir) {
        Ok(entries) => Ok(Some(entries)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error("list the vault")(error)),
    }
}

/// Removes the vault folder `dir`: its app folders, then `dir` once that empties it. A link among them goes as
/// a link, and where it led is returned.
fn remove_vault(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    if let Some(target) = link_target(dir)? {
        files::remove_folder_optional(dir)?;
        return Ok(vec![target]);
    }
    let mut targets = Vec::new();
    for app in App::ALL {
        let folder = dir.join(app.as_str());
        targets.extend(link_target(&folder)?);
        files::remove_folder_optional(&folder)?;
    }
    files::remove_folder_if_empty(dir)?;
    Ok(targets)
}

/// Where the link `path` leads, read from the link alone, or `None` when `path` is no link.
fn link_target(path: &Path) -> std::io::Result<Option<PathBuf>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            let target = fs::read_link(path)?;
            Ok(Some(match path.parent() {
                Some(parent) => parent.join(target),
                None => target,
            }))
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(None),
    }
}

/// A new key, kept in `item`.
fn new_key_in(item: &PasswordItem) -> Result<Secret<[u8; KEY_LEN]>, PortError> {
    let key = new_key()?;
    item.write(key.expose())?;
    Ok(key)
}

fn key_from(stored: &[u8]) -> Result<Secret<[u8; KEY_LEN]>, PortError> {
    <[u8; KEY_LEN]>::try_from(stored)
        .map(Secret::new)
        .map_err(|_| PortError::new("the vault key has the wrong length"))
}

fn new_key() -> Result<Secret<[u8; KEY_LEN]>, PortError> {
    let mut key = [0; KEY_LEN];
    getrandom::fill(&mut key).map_err(random_failed)?;
    Ok(Secret::new(key))
}

fn random_failed(error: getrandom::Error) -> PortError {
    PortError::new(format!("couldn't get random bytes: {error}"))
}

fn seal(key: &Key, additional_data: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, PortError> {
    let mut nonce = [0; NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(random_failed)?;
    let ciphertext = cipher(key)
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: plaintext,
                aad: additional_data,
            },
        )
        .map_err(|_| PortError::new("couldn't encrypt a saved login"))?;
    Ok([&MAGIC[..], &nonce, &ciphertext].concat())
}

fn open(key: &Key, additional_data: &[u8], sealed: &[u8]) -> Result<Vec<u8>, PortError> {
    let malformed = || PortError::new("a saved login file is not in the vault format");
    let rest = sealed.strip_prefix(&MAGIC[..]).ok_or_else(malformed)?;
    let (nonce, ciphertext) = rest.split_first_chunk::<NONCE_LEN>().ok_or_else(malformed)?;
    cipher(key)
        .decrypt(
            &XNonce::from(*nonce),
            Payload {
                msg: ciphertext,
                aad: additional_data,
            },
        )
        .map_err(|_| PortError::new("a saved login failed its integrity check"))
}

fn cipher(key: &Key) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(&(*key.expose()).into())
}

fn additional_data(app: App, account: &AccountKey, part: &str) -> Vec<u8> {
    format!("{app}\n{account}\n{part}").into_bytes()
}

/// The file name stem for an account.
fn file_id(account: &AccountKey) -> String {
    hex(&Sha256::digest(account.as_str().as_bytes())[..FILE_ID_LEN])
}

fn is_part_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn vault(dir: &Path) -> FileVault {
        let folders = Folders::moved_to(dir.to_owned());
        FileVault::new(&folders, &PasswordStore::new(&folders, true))
    }

    /// Where the folder store keeps the vault key of the hotswap home `dir`.
    fn key_file(dir: &Path) -> PathBuf {
        dir.join("password-store/hotswap")
            .join(key_account(&Folders::moved_to(dir.to_owned())))
    }

    fn login() -> LoginParts {
        let mut login = LoginParts::new();
        login.insert("oauth", b"{\"accessToken\":\"a\"}".to_vec());
        login.insert("cookies", vec![0, 1, 2, 255]);
        login
    }

    fn key() -> AccountKey {
        AccountKey::new("user", "org")
    }

    fn part_file(dir: &Path, app: App, part: &str) -> PathBuf {
        dir.join("vault")
            .join(app.as_str())
            .join(format!("{}.{part}", file_id(&key())))
    }

    #[tokio::test]
    async fn a_saved_login_comes_back_as_it_was_put() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        vault.put(App::ClaudeDesktop, &key(), &login()).await.unwrap();
        let back = vault.get(App::ClaudeDesktop, &key()).await.unwrap().unwrap();
        assert!(back.same_as(&login()));
    }

    #[tokio::test]
    async fn a_login_never_saved_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(vault(dir.path()).get(App::Codex, &key()).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn the_files_hold_neither_the_contents_nor_the_account() {
        let dir = tempfile::tempdir().unwrap();
        vault(dir.path()).put(App::ClaudeCode, &key(), &login()).await.unwrap();
        let path = part_file(dir.path(), App::ClaudeCode, "oauth");
        let sealed = fs::read(&path).unwrap();
        assert!(sealed.starts_with(&MAGIC));
        assert!(!sealed.windows(11).any(|w| w == b"accessToken"));
        assert!(!path.to_string_lossy().contains("user"));
    }

    #[tokio::test]
    async fn putting_a_login_drops_the_parts_it_lacks() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        vault.put(App::ClaudeDesktop, &key(), &login()).await.unwrap();
        let mut smaller = LoginParts::new();
        smaller.insert("oauth", b"{}".to_vec());
        vault.put(App::ClaudeDesktop, &key(), &smaller).await.unwrap();
        let back = vault.get(App::ClaudeDesktop, &key()).await.unwrap().unwrap();
        assert!(back.same_as(&smaller));
    }

    #[tokio::test]
    async fn a_deleted_login_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        vault.put(App::Codex, &key(), &login()).await.unwrap();
        vault.delete(App::Codex, &key()).await.unwrap();
        assert!(vault.get(App::Codex, &key()).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_file_moved_to_another_app_fails_to_open() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        vault.put(App::ClaudeCode, &key(), &login()).await.unwrap();
        let moved = part_file(dir.path(), App::ClaudeDesktop, "oauth");
        fs::create_dir_all(moved.parent().unwrap()).unwrap();
        fs::copy(part_file(dir.path(), App::ClaudeCode, "oauth"), &moved).unwrap();
        let error = vault.get(App::ClaudeDesktop, &key()).await.unwrap_err();
        assert_eq!(error.to_string(), "a saved login failed its integrity check");
    }

    #[tokio::test]
    async fn a_tampered_file_fails_to_open() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        vault.put(App::Codex, &key(), &login()).await.unwrap();
        let path = part_file(dir.path(), App::Codex, "cookies");
        let mut sealed = fs::read(&path).unwrap();
        *sealed.last_mut().unwrap() ^= 1;
        fs::write(&path, sealed).unwrap();
        assert!(vault.get(App::Codex, &key()).await.is_err());
    }

    #[tokio::test]
    async fn another_key_cannot_open_the_vault() {
        let dir = tempfile::tempdir().unwrap();
        vault(dir.path()).put(App::Codex, &key(), &login()).await.unwrap();
        fs::remove_file(key_file(dir.path())).unwrap();
        assert!(vault(dir.path()).get(App::Codex, &key()).await.is_err());
    }

    #[tokio::test]
    async fn purging_removes_the_saved_logins_and_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        vault.put(App::Codex, &key(), &login()).await.unwrap();
        assert_eq!(vault.purge().unwrap(), Vec::<PathBuf>::new());
        assert!(!dir.path().join("vault").exists());
        assert!(!dir.path().join("password-store").exists());
    }

    /// Moves the app's vault folder of the hotswap home `home` to `to`, and links it from where it was.
    #[cfg(unix)]
    fn move_and_link(home: &Path, app: App, to: &Path) {
        let from = home.join("vault").join(app.as_str());
        fs::rename(&from, to).unwrap();
        std::os::unix::fs::symlink(to, &from).unwrap();
    }

    /// Every file under `dir`, with its contents.
    #[cfg(unix)]
    fn files_under(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(files_under(&path));
            } else {
                let contents = fs::read(&path).unwrap();
                files.insert(path, contents);
            }
        }
        files
    }

    /// Purges the vault of the hotswap home `home`, whose `link` leads to `target`, and checks that the
    /// purge succeeds, deletes the key and the link, names `target`, and leaves every file in it as it was.
    #[cfg(unix)]
    fn purge_leaves_alone(vault: &FileVault, home: &Path, link: &Path, target: &Path) {
        let before = files_under(target);
        assert!(!before.is_empty());

        assert_eq!(vault.purge().unwrap(), [target]);

        assert_eq!(files_under(target), before);
        assert!(fs::symlink_metadata(link).is_err());
        assert!(!key_file(home).exists());
    }

    /// A vault in `dir/hs` with a saved Codex login, whose Codex folder is moved to `dir/synced` and linked.
    #[cfg(unix)]
    async fn vault_with_linked_codex_folder(dir: &Path) -> (FileVault, PathBuf, PathBuf) {
        let home = dir.join("hs");
        let vault = vault(&home);
        vault.put(App::Codex, &key(), &login()).await.unwrap();
        let synced = dir.join("synced");
        move_and_link(&home, App::Codex, &synced);
        assert!(vault.get(App::Codex, &key()).await.unwrap().unwrap().same_as(&login()));
        (vault, home, synced)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_purge_unlinks_a_linked_app_folder_and_keeps_the_saved_logins_and_other_files_there() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, home, synced) = vault_with_linked_codex_folder(dir.path()).await;
        fs::write(synced.join("notes.txt"), b"keep me").unwrap();

        purge_leaves_alone(&vault, &home, &home.join("vault/codex"), &synced);
        assert!(!home.join("vault").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_purge_keeps_a_manual_backup_in_a_linked_app_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, home, synced) = vault_with_linked_codex_folder(dir.path()).await;
        fs::write(
            synced.join(format!(".{}.oauth.backup.tmp", file_id(&key()))),
            b"keep me",
        )
        .unwrap();

        purge_leaves_alone(&vault, &home, &home.join("vault/codex"), &synced);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_purge_keeps_documents_with_hex_names_in_a_linked_app_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, home, synced) = vault_with_linked_codex_folder(dir.path()).await;
        fs::write(synced.join("0123456789abcdef0123456789abcdef.json"), b"{}").unwrap();

        purge_leaves_alone(&vault, &home, &home.join("vault/codex"), &synced);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_purge_keeps_what_an_app_link_into_the_vault_folder_leads_to() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("hs");
        let vault = vault(&home);
        vault.put(App::Codex, &key(), &login()).await.unwrap();
        let link = home.join("vault/codex");
        let archive = home.join("vault/archive");
        fs::rename(&link, &archive).unwrap();
        std::os::unix::fs::symlink("archive", &link).unwrap();
        fs::write(archive.join("notes.txt"), b"keep me").unwrap();

        purge_leaves_alone(&vault, &home, &link, &archive);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_purge_unlinks_an_app_folder_whose_target_cannot_be_reached() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("hs");
        let vault = vault(&home);
        vault.put(App::Codex, &key(), &login()).await.unwrap();
        let parent = dir.path().join("synced");
        fs::create_dir(&parent).unwrap();
        let target = parent.join("codex");
        move_and_link(&home, App::Codex, &target);
        let before = files_under(&target);
        let mode = fs::metadata(&parent).unwrap().permissions();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o000)).unwrap();

        let purged = vault.purge();

        fs::set_permissions(&parent, mode).unwrap();
        assert_eq!(purged.unwrap(), [target.as_path()]);
        assert_eq!(files_under(&target), before);
        assert!(!home.join("vault").exists());
        assert!(!key_file(&home).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_purge_unlinks_a_linked_vault_folder_and_keeps_everything_it_led_to() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("hs");
        let vault = vault(&home);
        vault.put(App::Codex, &key(), &login()).await.unwrap();
        vault.put(App::ClaudeCode, &key(), &login()).await.unwrap();
        let synced = dir.path().join("synced");
        fs::rename(home.join("vault"), &synced).unwrap();
        std::os::unix::fs::symlink(&synced, home.join("vault")).unwrap();
        fs::write(synced.join("notes.txt"), b"keep me").unwrap();
        assert!(vault.get(App::Codex, &key()).await.unwrap().unwrap().same_as(&login()));

        purge_leaves_alone(&vault, &home, &home.join("vault"), &synced);
    }

    #[tokio::test]
    async fn a_purge_that_cannot_delete_the_key_keeps_the_saved_logins_for_another_try() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::moved_to(dir.path().join("hs"));
        // A store at a path no OS accepts can't delete anything.
        let unreachable = dir.path().join("no\0store");
        let vault = FileVault::new(&folders, &PasswordStore::Files(unreachable));
        vault.put(App::Codex, &key(), &login()).await.unwrap();

        assert!(vault.purge().is_err());

        assert!(FileVault::key_in_folder_store(&folders));
        let reopened = FileVault::new(&folders, &PasswordStore::new(&folders, true));
        assert!(reopened.get(App::Codex, &key()).await.unwrap().is_some());
        reopened.purge().unwrap();
        assert!(!folders.data.join("vault").exists());
        assert!(!FileVault::key_in_folder_store(&folders));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_key_file_and_vault_files_are_for_the_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        vault(dir.path()).put(App::Codex, &key(), &login()).await.unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(fs::read(key_file(dir.path())).unwrap().len(), KEY_LEN);
        assert_eq!(mode(&key_file(dir.path())), 0o600);
        assert_eq!(mode(&part_file(dir.path(), App::Codex, "oauth")), 0o600);
        assert_eq!(mode(&dir.path().join("vault/codex")), 0o700);
    }

    #[tokio::test]
    async fn a_missing_key_with_saved_logins_is_an_error_not_a_new_key() {
        let dir = tempfile::tempdir().unwrap();
        vault(dir.path()).put(App::Codex, &key(), &login()).await.unwrap();
        fs::remove_file(key_file(dir.path())).unwrap();

        assert!(vault(dir.path()).get(App::Codex, &key()).await.is_err());
        assert!(!key_file(dir.path()).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_missing_key_is_not_replaced_when_an_apps_vault_folder_is_linked() {
        let dir = tempfile::tempdir().unwrap();
        vault(dir.path()).put(App::Codex, &key(), &login()).await.unwrap();
        let app = dir.path().join("vault/codex");
        let moved = dir.path().join("moved-codex");
        fs::rename(&app, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &app).unwrap();
        assert!(
            vault(dir.path())
                .get(App::Codex, &key())
                .await
                .unwrap()
                .unwrap()
                .same_as(&login())
        );
        fs::remove_file(key_file(dir.path())).unwrap();

        assert!(vault(dir.path()).get(App::Codex, &key()).await.is_err());
        assert!(!key_file(dir.path()).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unreadable_password_store_does_not_create_a_fallback_key_for_a_linked_vault() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("hs");
        vault(&home).put(App::Codex, &key(), &login()).await.unwrap();
        let app = home.join("vault/codex");
        let moved = dir.path().join("moved-codex");
        fs::rename(&app, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &app).unwrap();
        fs::remove_file(key_file(&home)).unwrap();
        let folders = Folders::moved_to(home);
        let store = PasswordStore::Files(dir.path().join("no\0store"));
        let vault = FileVault::new(&folders, &store);

        assert!(vault.put(App::ClaudeCode, &key(), &login()).await.is_err());
        assert!(!FileVault::key_in_folder_store(&folders));
        assert!(!folders.data.join("vault/claude-code").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_dangling_vault_folder_link_does_not_block_a_new_key() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        fs::create_dir(&root).unwrap();
        std::os::unix::fs::symlink(dir.path().join("missing"), root.join("codex")).unwrap();

        vault(dir.path()).put(App::ClaudeCode, &key(), &login()).await.unwrap();

        assert!(key_file(dir.path()).is_file());
    }

    #[tokio::test]
    async fn a_vault_that_cannot_be_listed_gets_no_new_key() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the vault folder belongs can't be listed, as a folder hotswap may not read.
        fs::write(dir.path().join("vault"), b"").unwrap();

        assert!(vault(dir.path()).put(App::Codex, &key(), &login()).await.is_err());
        assert!(!key_file(dir.path()).exists());
    }

    #[tokio::test]
    async fn without_a_password_store_a_vault_that_cannot_be_listed_gets_no_new_key() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::moved_to(dir.path().join("hs"));
        fs::create_dir_all(&folders.data).unwrap();
        fs::write(folders.data.join("vault"), b"").unwrap();
        let unreachable = dir.path().join("no\0store");
        let vault = FileVault::new(&folders, &PasswordStore::Files(unreachable));

        assert!(vault.put(App::Codex, &key(), &login()).await.is_err());
        assert!(!FileVault::key_in_folder_store(&folders));
    }

    #[tokio::test]
    async fn a_stray_file_beside_the_apps_folders_is_not_a_saved_login() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("vault")).unwrap();
        fs::write(dir.path().join("vault/.DS_Store"), b"").unwrap();

        vault(dir.path()).put(App::Codex, &key(), &login()).await.unwrap();
        assert!(key_file(dir.path()).exists());
    }

    #[tokio::test]
    async fn without_a_working_password_store_the_key_goes_to_the_folder_store() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::moved_to(dir.path().join("hs"));
        // A store at a path no OS accepts can't be read, as a password store that can't be reached.
        let unreachable = dir.path().join("no\0store");
        let vault = FileVault::new(&folders, &PasswordStore::Files(unreachable));
        assert!(!FileVault::key_in_folder_store(&folders));

        vault.put(App::Codex, &key(), &login()).await.unwrap();

        assert!(FileVault::key_in_folder_store(&folders));
        assert!(vault.get(App::Codex, &key()).await.unwrap().is_some());
    }

    #[test]
    fn each_hotswap_home_gets_its_own_password_store_account() {
        let default = key_account(&Folders::defaults(Path::new("/home/u")));
        let moved = key_account(&Folders::moved_to(PathBuf::from("/tmp/a")));
        let other = key_account(&Folders::moved_to(PathBuf::from("/tmp/b")));
        assert_eq!(default, "vault-key");
        assert!(moved.starts_with("vault-key-"));
        assert_ne!(moved, other);
    }
}
