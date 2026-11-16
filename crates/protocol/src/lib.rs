//! The hotswap API's contract: every message a client and the daemon exchange, how they are framed, the
//! API version, the capabilities, and the JSON Schema.
//!
//! The crate holds data and nothing else. It depends on no other hotswap crate, so a change inside
//! hotswap can't change the API by accident, and no type here can hold a secret.
//!
//! Its conventions, which the types enforce:
//! - every union is an object whose `type` field names its variant;
//! - fields and values are `snake_case`, except app IDs, which are the command names;
//! - an `Option` is always written, as `null`, and a request's optional fields may be left out;
//! - unknown fields are ignored, and every enum the daemon sends has a catch-all `Other` variant, kept
//!   out of the schema, so an older client reads a newer daemon.

#![warn(unreachable_pub)]

pub mod accounts;
pub mod error;
pub mod event;
pub mod frame;
pub mod hello;
pub mod remote;
pub mod reply;
pub mod request;
pub mod schema;
pub mod session;
pub mod settings;
pub mod sign_in;
pub mod time;
