//! The OS: the clock, processes, the background service, file watching, session transcripts, and
//! outlasting Ctrl-C; on Windows also the daemon's named pipe, and detaching the daemon.

pub(crate) mod attach;
pub(crate) mod clock;
#[cfg(windows)]
pub mod detach;
#[cfg(windows)]
pub(crate) mod file_id;
pub mod interrupt;
#[cfg(windows)]
pub mod pipe;
pub(crate) mod processes;
pub mod service;
pub(crate) mod transcripts;
pub(crate) mod watch;
