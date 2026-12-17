//! What a client does to sign in. The login itself never crosses the API: the app writes it where the
//! daemon reads it.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::AccountId;
use crate::time::Time;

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
    /// The program name, `claude` or `codex`. The client chooses its executable.
    pub program: String,
    pub args: Vec<String>,
    pub add_env: BTreeMap<String, String>,
}

/// A sign-in that landed on an account that is out, and what auto-swap did about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SignedInOut {
    /// When the account is back; `null` when a full window's reset time is unknown.
    pub back_at: Option<Time>,
    pub then: AfterSignedInOut,
    /// What happened, for people.
    pub message: String,
}

/// What the app did about a sign-in to an account that is out. The account stays saved either way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AfterSignedInOut {
    /// The app switched to `to`, the account the usual choice made.
    Switched { to: AccountId },
    /// Auto-swap is off for the app, so it stays on the account.
    AutoSwapOff,
    /// No other account has room, so the app stays on the account.
    NoAccountWithRoom,
    /// The switch failed, and the app stays on the account.
    SwitchFailed {
        /// Why, for people.
        message: String,
    },
    /// A kind from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}
