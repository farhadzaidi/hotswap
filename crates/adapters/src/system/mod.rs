//! The OS: the clock, processes, the background service, file watching, session transcripts, outlasting
//! Ctrl-C, and removing hotswap itself; on Windows also the daemon's named pipe, and detaching the daemon.

pub(crate) mod clock;
#[cfg(windows)]
pub mod detach;
pub mod interrupt;
#[cfg(windows)]
pub mod pipe;
pub(crate) mod processes;
pub mod removal;
pub mod service;
pub(crate) mod transcripts;
pub(crate) mod watch;
