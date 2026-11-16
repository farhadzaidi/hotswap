//! The daemon's Unix socket, readable only by the user: mode `0600`, in a folder that is the user's alone.

use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use hotswap_adapters::{Env, SOCKET_FILE, create_private_dir};

use super::Endpoint;

/// Whether the endpoint is known to be the user's without a daemon to ask: the socket sits in a folder
/// only the user can open.
pub const OWNER_KNOWN: bool = true;

/// The socket's path, and whether its folder is hotswap's own, which the daemon keeps private.
/// `$XDG_RUNTIME_DIR` is the system's, and private already.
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

/// The socket: in the state folder, or on Linux in `$XDG_RUNTIME_DIR` when it is set. A moved
/// `HOTSWAP_HOME` keeps the socket with it, so a second home never reaches the first one's daemon.
pub fn address(env: &Env) -> Address {
    #[cfg(target_os = "linux")]
    if env.folders.moved_to.is_none()
        && let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty())
    {
        return Address {
            path: PathBuf::from(runtime).join(SOCKET_FILE),
            own_folder: false,
        };
    }
    Address {
        path: env.folders.data.join(SOCKET_FILE),
        own_folder: true,
    }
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
                fs::set_permissions(folder, Permissions::from_mode(0o700))?;
            }
        }
        if let Err(error) = fs::remove_file(&address.path)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        let listener = tokio::net::UnixListener::bind(&address.path)?;
        fs::set_permissions(&address.path, Permissions::from_mode(0o600))?;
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
        };
        let address = address(&env);
        assert_eq!(address.path, Path::new("/tmp/hs/hotswap.sock"));
        assert!(address.own_folder);
    }
}
