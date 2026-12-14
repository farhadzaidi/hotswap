//! File helpers: reading files that may be missing, private folders, and atomic writes.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;

/// The Unix permission modes hotswap gives its files and folders, and the masks that read them.
#[cfg(unix)]
pub mod mode {
    /// A file only its owner may read and write.
    pub const OWNER_ONLY_FILE: u32 = 0o600;
    /// A folder only its owner may open.
    pub const OWNER_ONLY_FOLDER: u32 = 0o700;
    /// Read, write, and execute for the owner, the group, and others.
    pub const PERMISSION_BITS: u32 = 0o777;
    /// The permission bits with setuid, setgid, and sticky, which an app's file keeps as they were.
    pub const ALL_MODE_BITS: u32 = 0o7777;
    /// Execute for the owner, the group, or others.
    pub const EXECUTE_BITS: u32 = 0o111;
}

/// Whose file a write replaces, which decides its permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    /// hotswap's own file, or a login file the app keeps private: readable only by the user.
    Private,
    /// An app's file, which keeps the permissions it has.
    App,
}

/// The file's contents, or `None` when it doesn't exist.
pub(crate) fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Removes the file if it exists.
pub(crate) fn remove_optional(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Removes the folder with everything in it, or a link on its own, if it exists.
pub(crate) fn remove_folder_optional(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Removes the folder if it exists and is empty. One that holds anything else is kept.
pub(crate) fn remove_folder_if_empty(path: &Path) -> io::Result<()> {
    match fs::remove_dir(path) {
        Err(error) if !matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty) => Err(error),
        _ => Ok(()),
    }
}

/// Creates the folder and any missing parents, readable only by the user. An existing folder keeps its
/// permissions.
///
/// # Errors
///
/// Returns an error when the folder can't be created.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, mode::OWNER_ONLY_FOLDER);
    builder.create(path)
}

/// Replaces the file's contents atomically: a temporary file beside it, then a rename, so a reader never
/// sees half a file. A symlinked app file is written through its link.
pub(crate) fn write_atomic(path: &Path, contents: &[u8], owner: Owner) -> io::Result<()> {
    replace(path, contents, owner, |_| Ok(true)).map(|_| ())
}

/// What a file was when it was read: which file it is, its length, and when it last changed. Another
/// program's write or replacement since then changes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    inode: u64,
}

impl Stamp {
    /// The file's stamp, through a link, or `None` when it doesn't exist.
    pub(crate) fn of(path: &Path) -> io::Result<Option<Self>> {
        let meta = match fs::metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            inode: std::os::unix::fs::MetadataExt::ino(&meta),
        }))
    }
}

/// Replaces an app's file as [`write_atomic`] does, but only while it is still as it was read: `read` is
/// its stamp then, or `None` when it was missing. Returns whether it wrote; a file that changed meanwhile
/// keeps the other program's write.
pub(crate) fn write_atomic_unless_changed(path: &Path, contents: &[u8], read: Option<&Stamp>) -> io::Result<bool> {
    replace(path, contents, Owner::App, |target| {
        Ok(Stamp::of(target)?.as_ref() == read)
    })
}

/// Writes a temporary file beside the target, then renames it over the target when `still` says to.
/// Returns whether it renamed.
fn replace(
    path: &Path,
    contents: &[u8],
    owner: Owner,
    still: impl FnOnce(&Path) -> io::Result<bool>,
) -> io::Result<bool> {
    let target = match owner {
        Owner::App => fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()),
        Owner::Private => path.to_owned(),
    };
    let temp = temp_path(&target);
    let result = write_new(&temp, contents, mode(&target, owner)).and_then(|()| {
        let renames = still(&target)?;
        if renames {
            fs::rename(&temp, &target)?;
        }
        Ok(renames)
    });
    if !matches!(result, Ok(true)) {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(unix)]
fn mode(target: &Path, owner: Owner) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    match owner {
        Owner::Private => mode::OWNER_ONLY_FILE,
        Owner::App => fs::metadata(target).map_or(mode::OWNER_ONLY_FILE, |meta| {
            meta.permissions().mode() & mode::ALL_MODE_BITS
        }),
    }
}

#[cfg(not(unix))]
fn mode(_target: &Path, _owner: Owner) -> u32 {
    0
}

fn write_new(path: &Path, contents: &[u8], mode: u32) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    let mut file = options.open(path)?;
    // The creation mode is narrowed by the umask; an app file must keep exactly the mode it had.
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
    #[cfg(not(unix))]
    let _ = mode;
    file.write_all(contents)?;
    file.sync_all()
}

/// A temporary name beside `target`, unique within this process.
fn temp_path(target: &Path) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    target.with_file_name(format!(".{name}.{}-{n}.tmp", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_optional(&dir.path().join("nope")).unwrap(), None);
    }

    #[test]
    fn an_atomic_write_replaces_the_contents_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.json");
        write_atomic(&path, b"one", Owner::Private).unwrap();
        write_atomic(&path, b"two", Owner::Private).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn private_files_and_folders_are_for_the_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("a/b");
        create_private_dir(&folder).unwrap();
        let path = folder.join("f");
        write_atomic(&path, b"x", Owner::Private).unwrap();
        assert_eq!(fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn an_app_file_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        fs::write(&path, b"{}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&path, b"{\"a\":1}", Owner::App).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o644);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_app_file_is_written_through_its_link() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        let link = dir.path().join("link.json");
        fs::write(&real, b"old").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link, b"new", Owner::App).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read(&real).unwrap(), b"new");
    }
}
