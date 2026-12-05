//! `settings.json`, `state.json`, and the log, in hotswap's folders.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use hotswap_core::paths::{SETTINGS_FILE, STATE_FILE};
use hotswap_engine::ports::{LOG_ROTATE_BYTES, PortError, Store, StoreFile};

use crate::env::Folders;
use crate::files::{self, Owner};
use crate::io_error;

/// The extension of the log's previous part, which a full log moves to.
const ROTATED_LOG_EXTENSION: &str = "log.1";

pub struct FileStore {
    settings: PathBuf,
    state: PathBuf,
    log: PathBuf,
}

impl FileStore {
    pub fn new(folders: &Folders) -> Self {
        Self {
            settings: folders.config.join(SETTINGS_FILE),
            state: folders.data.join(STATE_FILE),
            log: folders.log(),
        }
    }

    /// Removes `settings.json`, `state.json`, and the log. Only for when no daemon runs.
    ///
    /// # Errors
    ///
    /// Returns an error when a file exists but can't be removed.
    pub(crate) fn remove_all(&self) -> Result<(), PortError> {
        for path in [
            &self.settings,
            &self.state,
            &self.log,
            &self.log.with_extension(ROTATED_LOG_EXTENSION),
        ] {
            files::remove_optional(path).map_err(io_error("remove a file"))?;
        }
        Ok(())
    }

    fn path(&self, file: StoreFile) -> &Path {
        match file {
            StoreFile::Settings => &self.settings,
            StoreFile::State => &self.state,
        }
    }
}

impl Store for FileStore {
    fn load(&self, file: StoreFile) -> Result<Option<Vec<u8>>, PortError> {
        files::read_optional(self.path(file)).map_err(io_error("read a file"))
    }

    fn save(&self, file: StoreFile, contents: &[u8]) -> Result<(), PortError> {
        let path = self.path(file);
        create_parent(path)?;
        files::write_atomic(path, contents, Owner::Private).map_err(io_error("write a file"))
    }

    fn append_log(&self, line: &str) -> Result<(), PortError> {
        create_parent(&self.log)?;
        if fs::metadata(&self.log).is_ok_and(|meta| meta.len() >= LOG_ROTATE_BYTES) {
            fs::rename(&self.log, self.log.with_extension(ROTATED_LOG_EXTENSION))
                .map_err(io_error("rotate the log"))?;
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, files::mode::OWNER_ONLY_FILE);
        let mut log = options.open(&self.log).map_err(io_error("open the log"))?;
        writeln!(log, "{line}").map_err(io_error("write the log"))
    }
}

fn create_parent(path: &Path) -> Result<(), PortError> {
    match path.parent() {
        Some(folder) => files::create_private_dir(folder).map_err(io_error("create hotswap's folder")),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &Path) -> FileStore {
        FileStore::new(&Folders {
            config: dir.join("config"),
            data: dir.join("data"),
            moved_to: None,
        })
    }

    #[test]
    fn files_load_as_saved_and_missing_ones_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        assert_eq!(store.load(StoreFile::State).unwrap(), None);
        store.save(StoreFile::Settings, b"{\"a\":1}").unwrap();
        store.save(StoreFile::State, b"{\"b\":2}").unwrap();
        assert_eq!(store.load(StoreFile::Settings).unwrap().unwrap(), b"{\"a\":1}");
        assert_eq!(store.load(StoreFile::State).unwrap().unwrap(), b"{\"b\":2}");
        assert!(dir.path().join("config/settings.json").exists());
        assert!(dir.path().join("data/state.json").exists());
    }

    #[test]
    fn log_lines_are_appended() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        store.append_log("one").unwrap();
        store.append_log("two").unwrap();
        let log = fs::read_to_string(dir.path().join("data/hotswap.log")).unwrap();
        assert_eq!(log, "one\ntwo\n");
    }

    #[test]
    fn a_full_log_moves_aside_replacing_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let data = dir.path().join("data");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("hotswap.log.1"), b"oldest").unwrap();
        let full = vec![b'x'; usize::try_from(LOG_ROTATE_BYTES).unwrap()];
        fs::write(data.join("hotswap.log"), &full).unwrap();

        store.append_log("fresh").unwrap();

        assert_eq!(fs::read(data.join("hotswap.log.1")).unwrap(), full);
        assert_eq!(fs::read_to_string(data.join("hotswap.log")).unwrap(), "fresh\n");
    }

    #[cfg(unix)]
    #[test]
    fn the_log_is_for_the_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        store(dir.path()).append_log("line").unwrap();
        let mode = fs::metadata(dir.path().join("data/hotswap.log"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
