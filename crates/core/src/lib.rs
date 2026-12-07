//! hotswap's account and usage model, and every rule it decides by.
//!
//! Everything here is a pure function over plain data. Nothing reads a file, the clock, or the
//! network, and nothing is async: callers pass in the current time and the local time zone.

#![warn(unreachable_pub)]

pub mod contract;
pub mod installed;
pub mod login;
pub mod model;
pub mod naming;
pub mod output;
pub mod paths;
pub mod refusal;
pub mod remote;
pub mod secret;
pub mod service;
pub mod session;
pub mod settings;
pub mod setup;
pub mod stop;
pub mod switching;
#[cfg(test)]
mod testing;
pub mod time;
pub mod usage;
