//! Auto-swap: what happens when a turn ends or fails at a limit, the early switch, waits and wakes,
//! continuing a Codex thread, and following up a spent reset as when an account comes back.

mod codex;
mod early;
pub(crate) mod hook;
mod room;
pub(crate) mod wake;
