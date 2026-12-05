//! Codex sign-in folders: a private `CODEX_HOME` for each `codex login`, in `<data>/sign-in/`.

use std::fs::{self, DirBuilder};
use std::io;
use std::path::{Path, PathBuf};

use hotswap_engine::ports::{LoginParts, PortError, SignInHomes};

use crate::apps::AppFiles;
use crate::apps::codex::{CONFIG_FILE, CodexFiles};
use crate::env::Folders;
use crate::files::{self, Owner};
use crate::{hex, io_error};

/// A sign-in folder's `config.toml`: Codex keeps the new login in `auth.json`, where hotswap reads it,
/// instead of in the password store.
const CONFIG: &str = "cli_auth_credentials_store = \"file\"\n";

/// How many random bytes name a sign-in folder, in hex.
const FOLDER_NAME_BYTES: usize = 8;

/// The sign-in folders, each named by random bytes so no two sign-ins share one.
pub struct CodexSignInHomes {
    base: PathBuf,
}

impl CodexSignInHomes {
    pub fn new(folders: &Folders) -> Self {
        Self {
            base: folders.data.join("sign-in"),
        }
    }

    /// Only a folder of this port's is ever read or removed.
    fn check(&self, home: &Path) -> Result<(), PortError> {
        if home.parent() == Some(self.base.as_path()) {
            Ok(())
        } else {
            Err(PortError::new(format!("{} isn't a sign-in folder", home.display())))
        }
    }
}

impl SignInHomes for CodexSignInHomes {
    fn create(&self) -> Result<PathBuf, PortError> {
        files::create_private_dir(&self.base).map_err(io_error("create the sign-in folders"))?;
        let mut name = [0; FOLDER_NAME_BYTES];
        getrandom::fill(&mut name)
            .map_err(|error| PortError::new(format!("couldn't name a sign-in folder: {error}")))?;
        let home = self.base.join(hex(&name));
        let mut builder = DirBuilder::new();
        // A new folder only, readable by the user alone.
        builder.recursive(false);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, files::mode::OWNER_ONLY_FOLDER);
        builder.create(&home).map_err(io_error("create a sign-in folder"))?;
        files::write_atomic(&home.join(CONFIG_FILE), CONFIG.as_bytes(), Owner::Private)
            .map_err(io_error("write the sign-in folder's config.toml"))?;
        Ok(home)
    }

    fn read_login(&self, home: &Path) -> Result<Option<LoginParts>, PortError> {
        self.check(home)?;
        CodexFiles::new(home).read_active()
    }

    fn remove(&self, home: &Path) -> Result<(), PortError> {
        self.check(home)?;
        remove_folder(home).map_err(io_error("remove a sign-in folder"))?;
        // The folder that holds them goes too once it is empty; one still in use stays.
        let _ = fs::remove_dir(&self.base);
        Ok(())
    }

    fn remove_all(&self) -> Result<(), PortError> {
        remove_folder(&self.base).map_err(io_error("remove the sign-in folders"))
    }
}

fn remove_folder(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use hotswap_engine::login::part;

    use super::*;

    fn homes(dir: &Path) -> CodexSignInHomes {
        CodexSignInHomes::new(&Folders::moved_to(dir.to_owned()))
    }

    #[test]
    fn a_sign_in_folder_is_new_private_and_keeps_the_login_in_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let homes = homes(dir.path());
        let first = homes.create().unwrap();
        let second = homes.create().unwrap();
        assert_ne!(first, second);
        assert_eq!(first.parent(), Some(dir.path().join("sign-in").as_path()));
        assert_eq!(fs::read_to_string(first.join("config.toml")).unwrap(), CONFIG);
        assert_eq!(fs::read_dir(&first).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&first), 0o700);
            assert_eq!(mode(&first.join("config.toml")), 0o600);
        }
    }

    #[test]
    fn the_login_codex_left_is_read_from_its_auth_json() {
        let dir = tempfile::tempdir().unwrap();
        let homes = homes(dir.path());
        let home = homes.create().unwrap();
        assert!(homes.read_login(&home).unwrap().is_none());
        fs::write(home.join("auth.json"), b"{\"tokens\":{}}").unwrap();
        let login = homes.read_login(&home).unwrap().unwrap();
        assert_eq!(login.get(part::AUTH).unwrap(), b"{\"tokens\":{}}");
    }

    #[test]
    fn removing_a_folder_removes_its_login_and_the_last_one_takes_the_parent_along() {
        let dir = tempfile::tempdir().unwrap();
        let homes = homes(dir.path());
        let (first, second) = (homes.create().unwrap(), homes.create().unwrap());
        fs::write(first.join("auth.json"), b"{}").unwrap();
        homes.remove(&first).unwrap();
        assert!(!first.exists());
        assert!(second.exists());
        homes.remove(&second).unwrap();
        assert!(!dir.path().join("sign-in").exists());
        homes.remove(&second).unwrap();
    }

    #[test]
    fn a_folder_that_isnt_a_sign_in_folder_is_never_read_or_removed() {
        let dir = tempfile::tempdir().unwrap();
        let homes = homes(dir.path());
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        assert!(homes.remove(&elsewhere).is_err());
        assert!(homes.remove(&dir.path().join("sign-in")).is_err());
        assert!(homes.read_login(&elsewhere).is_err());
        assert!(elsewhere.exists());
    }

    #[test]
    fn every_sign_in_folder_goes_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let homes = homes(dir.path());
        homes.remove_all().unwrap();
        homes.create().unwrap();
        homes.create().unwrap();
        homes.remove_all().unwrap();
        assert!(!dir.path().join("sign-in").exists());
    }
}
