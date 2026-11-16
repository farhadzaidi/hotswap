//! The commands that do more in this process than send one request and show its result: they ask the
//! person, run an app's sign-in, read the machine, or set up the daemon itself.

pub mod api_endpoint;
pub mod doctor;
pub mod install;
pub mod remote;
pub mod sign_in;
