//! The daemon's named pipe, `\\.\pipe\hotswap-<user>`, which only the user can open.

use std::fs::File;
use std::io;

use hotswap_adapters::Env;
use hotswap_adapters::pipe::{self, PipeListener};
use tokio::net::windows::named_pipe::NamedPipeServer;

use super::Endpoint;

/// Whether the endpoint is known to be the user's without a daemon to ask. Every user shares the pipes'
/// names, so only a connection, which checks the pipe's owner, can tell.
pub const OWNER_KNOWN: bool = false;

/// The pipe's name.
pub struct Address(String);

impl Address {
    pub fn endpoint(&self) -> Endpoint {
        Endpoint::Pipe { name: self.0.clone() }
    }

    /// No file: a named pipe goes with the last handle to it, however the daemon exits.
    #[expect(
        clippy::unused_self,
        reason = "the other systems' address has a file, and callers ask either one the same way"
    )]
    pub fn file(&self) -> Option<std::path::PathBuf> {
        None
    }
}

/// The user's pipe. A moved `HOTSWAP_HOME` adds a hash of its path, so a second home never reaches
/// another home's daemon.
pub fn address(env: &Env) -> Address {
    let mut name = String::from(r"\\.\pipe\hotswap");
    for part in [env.user.clone(), env.folders.home_tag()].into_iter().flatten() {
        name.push('-');
        name.push_str(&part);
    }
    Address(name)
}

/// A client's connection: the pipe, opened as a file.
pub type Stream = File;

/// Connects to the daemon, or `None` when it has no pipe.
pub fn connect(address: &Address) -> io::Result<Option<Stream>> {
    pipe::connect(&address.0)
}

pub struct Listener(PipeListener);

impl Listener {
    pub fn bind(address: &Address) -> io::Result<Self> {
        PipeListener::bind(&address.0).map(Self)
    }

    pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
        self.0.accept().await
    }

    /// Stops listening. The pipe goes with its last instance.
    pub fn close(self) {
        drop(self.0);
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use hotswap_adapters::Folders;

    use super::*;

    fn env(user: Option<&str>, folders: Folders) -> Env {
        Env {
            home: PathBuf::from(r"C:\Users\u"),
            user: user.map(str::to_owned),
            codex_home: PathBuf::from(r"C:\Users\u\.codex"),
            folders,
            path: None,
            pathext: None,
        }
    }

    #[test]
    fn the_pipe_is_named_for_the_user_and_a_moved_home_gets_its_own() {
        let defaults = Folders::defaults(Path::new(r"C:\Users\u"));
        assert_eq!(address(&env(Some("jo"), defaults)).0, r"\\.\pipe\hotswap-jo");
        let home = |dir: &str| Folders::moved_to(PathBuf::from(dir));
        let first = address(&env(Some("jo"), home(r"C:\t\a"))).0;
        let second = address(&env(Some("jo"), home(r"C:\t\b"))).0;
        assert!(first.starts_with(r"\\.\pipe\hotswap-jo-"), "{first}");
        assert_ne!(first, second);
        assert_eq!(
            address(&env(None, home(r"C:\t\a"))).0.len(),
            r"\\.\pipe\hotswap-".len() + 16
        );
    }
}
