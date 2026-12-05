//! When and where to switch: the account choice, the limit decision, waiting for an account to come back,
//! continuing a Codex thread, what a spent reset or a new login that is out changes, and how long the
//! records behind those decisions are kept.

pub mod codex;
pub mod limit;
pub mod new_login;
pub mod pick;
pub mod reset;
pub mod retention;
pub mod wait;

use serde::{Deserialize, Serialize};

/// A step that brings back what a switch stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Restore {
    Reopen,
    RestartDaemon,
}
