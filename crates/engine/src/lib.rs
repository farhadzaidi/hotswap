//! The daemon's state and event loop, the ports it reaches the outside world through, the API's boundary,
//! and how state is saved.
//!
//! Every decision comes from `hotswap_core`; the engine gathers the facts through its ports, applies
//! the decisions, and remembers the results.

#![warn(unreachable_pub)]

mod accounts;
mod answer;
mod api;
mod autoswap;
mod engine;
mod join;
pub mod login;
mod notice;
pub mod ports;
mod remote;
mod settings;
pub mod state;
mod stop;
mod tasks;
mod timers;

pub use api::{Responder, Responses};
pub use engine::{Engine, Event, EventReceiver, EventSender, channel, log_line};
pub use stop::{Inbox, Stopped, Stops};
