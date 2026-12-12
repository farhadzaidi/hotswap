//! Saved accounts and the active login of each app: capturing a login, switching to an account, the
//! commands that change accounts, Claude Code's approved session moves between them, reading usage,
//! renewing saved logins before they expire, signing in, each app's setup, and what `accounts.list` and
//! `accounts.verify` report.

pub(crate) mod capture;
mod commands;
pub(crate) mod listing;
mod moves;
mod renewal;
pub(crate) mod reset;
mod setup;
pub(crate) mod signin;
pub(crate) mod switch;
pub(crate) mod usage;
mod verify;
