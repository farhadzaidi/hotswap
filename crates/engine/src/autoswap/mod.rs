//! Auto-swap: what happens when a turn ends or fails at a limit, the early switch, waits and wakes,
//! continuing a Codex thread whenever an account becomes usable, following up a spent reset as when an
//! account comes back, and checking a new login that may be out already.

pub(crate) mod codex;
mod early;
pub(crate) mod hook;
mod new_login;
mod room;
pub(crate) mod wake;
