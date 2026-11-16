//! Remote: the second Claude Code config folder, the orchestrator, and making sessions remote or local.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::AccountId;
use crate::time::Time;

/// Which running sessions a request names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionSelector {
    All,
    /// By its Claude Code session name, or else by the start of its ID.
    Named {
        name: String,
    },
}

/// A host's own session, which the daemon never stops or starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HostSession {
    pub session_id: String,
    #[serde(default)]
    pub name: Option<String>,
    /// Its working folder.
    #[serde(default)]
    pub cwd: Option<String>,
}

/// A `claude` command for a client to run, in place of the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClaudeCommand {
    /// `claude`, to find on the client's own `PATH`.
    pub program: String,
    pub args: Vec<String>,
    /// The folder to run it in.
    pub cwd: Option<String>,
    /// Variables to set.
    pub set_env: BTreeMap<String, String>,
    /// Variables to remove from the client's environment first.
    pub unset_env: Vec<String>,
}

/// What remote keeps in the settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteSettingsView {
    /// Where the orchestrator works.
    pub folder: String,
    /// The orchestrator's permission mode, as Claude Code names it.
    pub mode: String,
    /// The orchestrator's name in the Claude app.
    pub title: String,
}

/// The account the remote config is signed in to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteAccount {
    pub email: String,
    /// The account as hotswap saved it for `claude-code`, or `null` when it isn't saved.
    pub saved: Option<AccountId>,
    /// Whether the saved account is a reserve account.
    pub reserve: bool,
}

/// An account setup can sign in to, or one it found signed in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccountChoice {
    /// The name hotswap saved it under, or `null` for an account it hasn't saved.
    pub name: Option<String>,
    pub email: Option<String>,
    pub reserve: bool,
}

/// Whether remote runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RemoteState {
    /// No settings, or the remote config isn't signed in.
    NotSetUp,
    /// Set up, and the orchestrator is stopped.
    Stopped,
    /// The orchestrator should run.
    Running,
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchestratorState {
    Stopped,
    /// It should run, and isn't connected yet or has lost its connection.
    Connecting,
    Connected,
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// Why the daemon restarted the orchestrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchestratorRestart {
    /// Its process was gone.
    Gone,
    /// No Remote Control connection for too long.
    Offline,
    /// The machine slept.
    Slept,
    /// Its usage limit reset.
    LimitReset,
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LastRestart {
    pub at: Time,
    pub reason: OrchestratorRestart,
}

/// The orchestrator as it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Orchestrator {
    pub state: OrchestratorState,
    /// `https://claude.ai/code/<session>`, while connected.
    pub link: Option<String>,
    /// Its background job ID.
    pub job_id: Option<String>,
    /// The daemon's last restart of it.
    pub last_restart: Option<LastRestart>,
}

/// A running Claude Code session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunningSession {
    pub session_id: String,
    pub name: Option<String>,
    pub cwd: Option<String>,
    /// Its background job ID, for a background session; `null` for one in its own terminal.
    pub job_id: Option<String>,
    /// Whether Remote Control is connected.
    pub connected: bool,
    pub link: Option<String>,
    /// What shows it in a terminal, for a background session.
    pub attach: Option<ClaudeCommand>,
}

/// Remote as it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteStatus {
    /// `null` before setup.
    pub settings: Option<RemoteSettingsView>,
    /// The remote config's folder.
    pub config: String,
    /// `null` while the remote config isn't signed in.
    pub account: Option<RemoteAccount>,
    pub state: RemoteState,
    pub orchestrator: Orchestrator,
    /// Sessions on the remote config, apart from the orchestrator.
    pub remote: Vec<RunningSession>,
    /// Sessions on Claude Code's own config: interactive ones and background ones.
    pub local: Vec<RunningSession>,
}

/// The entries setup's mirror changed in the remote config, and those it kept as the folder's own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Mirror {
    pub changed: Vec<String>,
    pub kept: Vec<String>,
}

/// What setup did with the orchestrator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OrchestratorSetUp {
    pub change: OrchestratorChange,
    /// Whether it started a new conversation.
    pub new_conversation: bool,
    pub orchestrator: Orchestrator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchestratorChange {
    /// It wasn't running, and starts now.
    Started,
    /// It ran, and restarts with new settings.
    Restarted,
    /// It runs as it was.
    Running,
    /// `remote.off` stopped it.
    Stopped,
    /// `remote.off` came from inside it, so it keeps running.
    KeptRunning,
    /// It wasn't running.
    NotRunning,
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// The sign-in setup waits for: run `command`, then send `remote.setup` again with `after_sign_in`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteSignIn {
    pub command: ClaudeCommand,
    /// The account to sign in to.
    pub account: AccountChoice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MoveOutcome {
    /// It runs on the remote config with Remote Control.
    Remote,
    /// It runs on Claude Code's own config.
    Local,
    Skipped,
    /// It runs on the remote config, but Remote Control didn't connect.
    NotConnected,
    /// It stopped, but didn't start again; `message` says how to continue it.
    NotStarted,
    /// A host's session: `host_action` says what to do.
    Host,
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

impl MoveOutcome {
    /// Whether the session ended up where it was asked to go, or with its host.
    pub fn succeeded(self) -> bool {
        matches!(self, Self::Remote | Self::Local | Self::Host)
    }
}

/// One session's result of a move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MovedSession {
    pub session_id: String,
    pub name: Option<String>,
    pub outcome: MoveOutcome,
    /// The result in words, with what to do when hotswap couldn't do it.
    pub message: String,
    /// Its link in the Claude app, once connected.
    pub link: Option<String>,
    /// What shows it in a terminal, once it runs in the background.
    pub attach: Option<ClaudeCommand>,
    /// Whether a terminal claimed the attach queued for it.
    pub attached: bool,
    pub host_action: Option<HostAction>,
}

/// What a host does itself for one of its sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostAction {
    /// Stop the session, then run `command`, which resumes it on the remote config with Remote Control and
    /// sends `message` as its next turn.
    Remote { command: ClaudeCommand, message: String },
    /// The session is stopped, and Remote Control is cleared in its transcript: run `command` to resume it
    /// on Claude Code's own config.
    Local { command: ClaudeCommand },
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// What made sessions local.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MoveTrigger {
    /// A client asked.
    Command,
    /// The remote account reached its usage limit.
    UsageLimit,
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// What `remote.remove` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Removed {
    pub sessions: Vec<MovedSession>,
    /// Whether it stopped a running orchestrator.
    pub orchestrator_stopped: bool,
    /// The account it signed out, when the remote config was signed in.
    pub signed_out: Option<AccountChoice>,
    /// `null` when a session stayed remote, and nothing else was removed.
    pub folder: Option<FolderRemoval>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FolderRemoval {
    Deleted,
    /// It holds `~/.claude`, so it stays.
    Kept,
    #[serde(other)]
    #[schemars(skip)]
    Other,
}
