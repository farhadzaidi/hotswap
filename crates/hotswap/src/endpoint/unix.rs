//! The daemon's Unix socket, readable only by the user: mode `0600`, in a folder that is the user's alone.

use std::fs::{self, Permissions};
use std::io;
#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
#[cfg(target_os = "linux")]
use std::os::unix::net::SocketAddr;
use std::os::unix::net::UnixStream;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
use hotswap_adapters::mode::PERMISSION_BITS;
use hotswap_adapters::mode::{OWNER_ONLY_FILE, OWNER_ONLY_FOLDER};
use hotswap_adapters::{Env, create_private_dir};
use hotswap_core::paths::SOCKET_FILE;

use super::Endpoint;

/// Where systemd makes each user's runtime folder, `/run/user/<uid>`.
#[cfg(target_os = "linux")]
const RUNTIME_FOLDERS: &str = "/run/user";

/// Whether the endpoint is known to be the user's without a daemon to ask: the socket sits in a folder
/// only the user can open.
pub const OWNER_KNOWN: bool = true;

/// The socket's path, and whether its folder is hotswap's own, which the daemon keeps private. The runtime
/// folder is the system's, and found private already.
pub struct Address {
    path: PathBuf,
    own_folder: bool,
}

impl Address {
    pub fn endpoint(&self) -> Endpoint {
        Endpoint::Unix {
            path: self.path.display().to_string(),
        }
    }

    /// The socket's file, which a daemon that exits without closing its listener removes itself.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "a named pipe has no file, so the other systems' address returns `None`"
    )]
    pub fn file(&self) -> Option<PathBuf> {
        Some(self.path.clone())
    }
}

/// The socket: in the state folder, or on Linux in the user's runtime folder when there is one. A moved
/// `HOTSWAP_HOME` keeps the socket with it, so a second home never reaches the first one's daemon.
pub fn address(env: &Env) -> Address {
    #[cfg(target_os = "linux")]
    if env.folders.moved_to.is_none()
        && let Some(runtime) = runtime_dir()
    {
        return Address {
            path: runtime.join(SOCKET_FILE),
            own_folder: false,
        };
    }
    Address {
        path: env.folders.data.join(SOCKET_FILE),
        own_folder: true,
    }
}

/// `$XDG_RUNTIME_DIR`, else the folder systemd makes for it, whichever is the user's alone. The daemon under
/// systemd always has the variable, but a hook in a shell without it (`su`, some SSH setups) must still
/// find the same socket. A variable that names another folder isn't trusted with the socket.
#[cfg(target_os = "linux")]
fn runtime_dir() -> Option<PathBuf> {
    // `/proc/self` belongs to this process's effective user.
    let uid = fs::metadata("/proc/self").ok()?.uid();
    runtime_dir_of(std::env::var_os("XDG_RUNTIME_DIR"), uid)
}

#[cfg(target_os = "linux")]
fn runtime_dir_of(set: Option<std::ffi::OsString>, uid: u32) -> Option<PathBuf> {
    let systemds = PathBuf::from(RUNTIME_FOLDERS).join(uid.to_string());
    set.map(PathBuf::from)
        .into_iter()
        .chain([systemds])
        .find(|dir| is_private_runtime_dir(dir, uid))
}

/// Whether the folder is the user's alone, at an absolute path, as a runtime folder must be, and short
/// enough for the socket's path to fit a socket address, which the daemon could never bind otherwise.
#[cfg(target_os = "linux")]
fn is_private_runtime_dir(dir: &Path, uid: u32) -> bool {
    dir.is_absolute()
        && SocketAddr::from_pathname(dir.join(SOCKET_FILE)).is_ok()
        && fs::metadata(dir)
            .is_ok_and(|meta| meta.is_dir() && meta.uid() == uid && meta.mode() & PERMISSION_BITS == OWNER_ONLY_FOLDER)
}

/// A client's connection.
pub type Stream = UnixStream;

/// Connects to the daemon, or `None` when none listens: no socket, or one left by a daemon that is gone.
pub fn connect(address: &Address) -> io::Result<Option<Stream>> {
    match UnixStream::connect(&address.path) {
        Ok(stream) => Ok(Some(stream)),
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The daemon's socket. Closing removes its file, so the file's absence means the daemon is done.
pub struct Listener {
    listener: tokio::net::UnixListener,
    path: PathBuf,
}

impl Listener {
    /// Opens the socket for the user only. Only the daemon holding the lock calls this, so a socket file
    /// left here belongs to a daemon that is gone.
    pub fn bind(address: &Address) -> io::Result<Self> {
        if let Some(folder) = address.path.parent() {
            create_private_dir(folder)?;
            if address.own_folder {
                fs::set_permissions(folder, Permissions::from_mode(OWNER_ONLY_FOLDER))?;
            }
        }
        if let Err(error) = fs::remove_file(&address.path)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        let listener = tokio::net::UnixListener::bind(&address.path)?;
        fs::set_permissions(&address.path, Permissions::from_mode(OWNER_ONLY_FILE))?;
        Ok(Self {
            listener,
            path: address.path.clone(),
        })
    }

    pub async fn accept(&mut self) -> io::Result<tokio::net::UnixStream> {
        self.listener.accept().await.map(|(stream, _)| stream)
    }

    /// Stops listening and removes the socket.
    pub fn close(self) {
        drop(self.listener);
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use hotswap_adapters::Folders;

    use super::*;

    #[test]
    fn a_moved_home_keeps_the_socket_in_its_state_folder() {
        let env = Env {
            home: PathBuf::from("/home/u"),
            user: None,
            codex_home: PathBuf::from("/home/u/.codex"),
            folders: Folders::moved_to(PathBuf::from("/tmp/hs")),
            path: None,
            pathext: None,
        };
        let address = address(&env);
        assert_eq!(address.path, Path::new("/tmp/hs/hotswap.sock"));
        assert!(address.own_folder);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_folder_that_is_the_users_alone_counts_as_the_runtime_folder() {
        let dir = tempfile::tempdir().unwrap();
        let uid = fs::metadata(dir.path()).unwrap().uid();
        let readable_by_all = 0o755;

        fs::set_permissions(dir.path(), Permissions::from_mode(OWNER_ONLY_FOLDER)).unwrap();
        assert!(is_private_runtime_dir(dir.path(), uid));
        assert!(!is_private_runtime_dir(dir.path(), uid + 1), "another user's folder");

        fs::set_permissions(dir.path(), Permissions::from_mode(readable_by_all)).unwrap();
        assert!(!is_private_runtime_dir(dir.path(), uid));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn xdg_runtime_dir_counts_only_when_it_is_absolute_and_the_users_alone() {
        let dir = tempfile::tempdir().unwrap();
        let uid = fs::metadata(dir.path()).unwrap().uid();
        // An ID no user has, so the fallback under /run/user is never there.
        let nobodys = u32::MAX - 1;
        let set = |path: &Path| Some(path.as_os_str().to_owned());

        fs::set_permissions(dir.path(), Permissions::from_mode(OWNER_ONLY_FOLDER)).unwrap();
        assert_eq!(runtime_dir_of(set(dir.path()), uid), Some(dir.path().to_owned()));
        assert_eq!(runtime_dir_of(set(dir.path()), nobodys), None, "another user's folder");
        assert_eq!(runtime_dir_of(set(Path::new("run/user")), nobodys), None);
        assert_eq!(runtime_dir_of(set(Path::new("")), nobodys), None);

        // The user's own `/run/user` folder may be found instead, as it should.
        fs::set_permissions(dir.path(), Permissions::from_mode(0o755)).unwrap();
        assert_ne!(runtime_dir_of(set(dir.path()), uid), Some(dir.path().to_owned()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_relative_path_is_refused_even_when_it_points_to_a_private_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), Permissions::from_mode(0o700)).unwrap();
        let absolute = dir.path().canonicalize().unwrap();
        let uid = fs::metadata(&absolute).unwrap().uid();
        let cwd = std::env::current_dir().unwrap();
        let mut relative: PathBuf = cwd.ancestors().skip(1).map(|_| "..").collect();
        relative.push(absolute.strip_prefix("/").unwrap());
        assert_eq!(relative.canonicalize().unwrap(), absolute);
        assert!(is_private_runtime_dir(&absolute, uid));
        assert!(!is_private_runtime_dir(&relative, uid));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_runtime_folder_that_cant_fit_a_unix_socket_address_is_skipped() {
        use std::os::unix::net::SocketAddr;

        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("r".repeat(120));
        fs::create_dir(&runtime).unwrap();
        fs::set_permissions(&runtime, Permissions::from_mode(0o700)).unwrap();
        let uid = fs::metadata(&runtime).unwrap().uid();
        assert!(SocketAddr::from_pathname(runtime.join("hotswap.sock")).is_err());

        assert_ne!(
            runtime_dir_of(Some(runtime.clone().into_os_string()), uid),
            Some(runtime)
        );
    }
}
