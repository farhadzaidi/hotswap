//! What a client does to sign in. The login itself never crosses the API: the app writes it where the
//! daemon reads it.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The client's part of a sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SignInStep {
    /// Run a program where the person can follow it, and wait for it to exit.
    Run(RunCommand),
    /// The daemon reopened the app at its sign-in screen; the person signs in there.
    InApp,
    /// A step from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// A program for the client to run with its own environment, without the variables that bypass the
/// saved login, and with `add_env` added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunCommand {
    /// An absolute path, or a bare name to find on the client's own `PATH`.
    pub program: String,
    pub args: Vec<String>,
    pub add_env: BTreeMap<String, String>,
}
