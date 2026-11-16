//! Where commands and hook clients reach the daemon: a Unix socket, or on Windows a named pipe. Each OS's
//! module gives the address, a client's blocking connection, and the daemon's listener.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use serde::Serialize;
#[cfg(unix)]
pub use unix::{Address, Listener, OWNER_KNOWN, Stream, address, connect};
#[cfg(windows)]
pub use windows::{Address, Listener, OWNER_KNOWN, Stream, address, connect};

/// Where the daemon listens, as `hotswap api endpoint` tells hosts: each OS has one of the two.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Endpoint {
    #[cfg(unix)]
    Unix { path: String },
    #[cfg(windows)]
    Pipe { name: String },
}
