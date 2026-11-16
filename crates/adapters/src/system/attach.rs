//! The files the shell hook looks for: `attach/<terminal key>` in hotswap's state folder, one per terminal
//! an attach is queued for. Empty files; the daemon keeps what each one means.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use hotswap_core::remote::attach::{ATTACH_FOLDER, TerminalKey};
use hotswap_engine::ports::{AttachMarkers, PortError};

use crate::env::Folders;
use crate::files::{self, Owner};
use crate::io_error;

pub struct AttachFiles {
    folder: PathBuf,
}

impl AttachFiles {
    pub fn new(folders: &Folders) -> Self {
        Self {
            folder: folders.data.join(ATTACH_FOLDER),
        }
    }

    /// The folder the shell hook checks, which `hotswap init` names.
    pub fn folder(&self) -> &PathBuf {
        &self.folder
    }
}

impl AttachMarkers for AttachFiles {
    fn mark(&self, key: &TerminalKey) -> Result<(), PortError> {
        files::create_private_dir(&self.folder).map_err(io_error("create the attach folder"))?;
        files::write_atomic(&self.folder.join(key.as_str()), b"", Owner::Private).map_err(io_error("queue an attach"))
    }

    fn unmark(&self, key: &TerminalKey) -> Result<(), PortError> {
        files::remove_optional(&self.folder.join(key.as_str())).map_err(io_error("remove a queued attach"))
    }

    fn clear(&self) -> Result<(), PortError> {
        match fs::remove_dir_all(&self.folder) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(io_error("remove the queued attaches")(error)),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_is_a_file_named_by_its_terminal_and_clearing_removes_them_all() {
        let home = tempfile::tempdir().unwrap();
        let markers = AttachFiles::new(&Folders::moved_to(home.path().to_owned()));
        let key = TerminalKey::parse("ttys004").unwrap();
        markers.mark(&key).unwrap();
        assert!(markers.folder().join("ttys004").is_file());
        markers.unmark(&key).unwrap();
        markers.unmark(&key).unwrap();
        assert!(!markers.folder().join("ttys004").exists());
        markers.mark(&key).unwrap();
        markers.clear().unwrap();
        markers.clear().unwrap();
        assert!(!markers.folder().exists());
    }
}
