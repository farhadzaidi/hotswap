//! What the daemon sends: its hello, then progress, then one result or error, then a subscription's
//! events.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::{AccountEntry, AccountId, Accounts, AfterReset, App, Misfiled, SpentReset, Warning};
use crate::error::ApiError;
use crate::event::EventEnvelope;
use crate::hello::DaemonHello;
use crate::remote::{
    ClaudeCommand, Mirror, MovedSession, OrchestratorChange, OrchestratorSetUp, RemoteAccount, RemoteSettingsView,
    RemoteSignIn, RemoteStatus, Removed,
};
use crate::session::DoneReason;
use crate::settings::SettingsView;
use crate::sign_in::{SignInStep, SignedInOut};
use crate::time::Time;

/// Every message the daemon sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "a message is built once and moved to its client's queue; a box would only add an allocation"
)]
pub enum DaemonMessage {
    Hello(DaemonHello),
    /// Zero or more, before the result.
    Progress {
        progress: Progress,
    },
    Result {
        result: Outcome,
    },
    Error {
        error: ApiError,
    },
    /// After a subscription's result, until the connection closes.
    Event(EventEnvelope),
    /// A message from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// Where a held request stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Progress {
    /// hotswap switched; running sessions need until `until` to use the new login, and the verdict comes
    /// then.
    Settling { until: Time },
    /// Every account is out. The daemon decides again at `until`, after the first account is back.
    Waiting { until: Time, back_at: Time },
    /// Progress from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// The result of a request, one kind per outcome.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Outcome {
    Accounts {
        accounts: Accounts,
    },
    Switched {
        app: App,
        from: Option<AccountId>,
        account: AccountEntry,
        warnings: Vec<Warning>,
    },
    /// The app already used the account; nothing changed.
    AlreadyOn {
        app: App,
        account: AccountEntry,
    },
    ReserveSet {
        app: App,
        account: AccountEntry,
    },
    Renamed {
        app: App,
        old_name: String,
        account: AccountEntry,
    },
    Removed {
        app: App,
        account: AccountId,
    },
    /// A banked reset was spent. `account` is the entry after the spend.
    ResetSpent {
        app: App,
        account: AccountEntry,
        reset: SpentReset,
        /// The service's names for the windows it cleared, when it says (Anthropic).
        cleared: Vec<String>,
        /// How many windows it reset, when the service says (Codex).
        windows_reset: Option<u32>,
        /// What the app's active account did after the spend.
        active: AfterReset,
        /// How many sessions' waits for an account the spend ended; each gets its verdict.
        waits_ended: u32,
        /// How many Codex threads that stopped at a limit continue through Codex's own daemon.
        threads_continuing: u32,
    },
    Verified {
        misfiled: Vec<Misfiled>,
    },
    Settings {
        settings: SettingsView,
    },
    /// A session's verdict: send `message`, or words of the host's own, as its next turn.
    Continue {
        message: String,
        /// The active account.
        account: AccountId,
        /// hotswap switched since the session failed.
        switched: bool,
        /// Start a new app process for the session first: a running Codex keeps the login it started with.
        restart: bool,
    },
    /// A session's verdict: nothing for it to do.
    Done {
        reason: DoneReason,
    },
    /// The client holds the session until it closes the connection. Nothing more comes on it.
    SessionHeld {
        app: App,
        session_id: String,
    },
    SignInStarted {
        sign_in: String,
        app: App,
        /// The sign-in ends by itself then.
        expires_at: Time,
        step: SignInStep,
        /// What reopening the app at its sign-in screen couldn't bring back.
        warnings: Vec<Warning>,
    },
    SignedIn {
        app: App,
        account: AccountEntry,
        /// hotswap didn't know the account before; signing in to a known one repairs its saved login.
        new_account: bool,
        warnings: Vec<Warning>,
        /// The account is out, and what auto-swap did about it; `null` when it has room, its usage is
        /// unknown, or the app doesn't auto-swap.
        out: Option<SignedInOut>,
    },
    /// The sign-in worked, but the service hasn't confirmed the account yet.
    SignInUnconfirmed {
        app: App,
    },
    SignInCancelled,
    /// Events follow on the same connection.
    Subscribed {
        /// Changes each time the daemon starts.
        run_id: String,
        settings: SettingsView,
        accounts: Accounts,
    },
    RemoteStatus {
        status: RemoteStatus,
    },
    /// Remote is set up, or, with `sign_in`, waits for the remote config to be signed in: run that step, then
    /// send `remote.setup` again with `after_sign_in`.
    RemoteSetUp {
        settings: RemoteSettingsView,
        mirror: Mirror,
        account: Option<RemoteAccount>,
        sign_in: Option<RemoteSignIn>,
        /// What setup did with the orchestrator, once the remote config is signed in.
        orchestrator: Option<OrchestratorSetUp>,
    },
    /// Sessions were made remote, or a new one started.
    RemoteMoved {
        sessions: Vec<MovedSession>,
        /// The orchestrator wasn't running, and this started it.
        orchestrator_started: bool,
    },
    /// Sessions were made local.
    RemoteMovedBack {
        sessions: Vec<MovedSession>,
        /// What became of the orchestrator, when the request asked to stop it.
        orchestrator: Option<OrchestratorChange>,
    },
    RemoteRemoved {
        removed: Removed,
    },
    /// Run `command` to show the session in this terminal.
    RemoteAttach {
        session_id: String,
        name: Option<String>,
        command: ClaudeCommand,
    },
    /// No attach is queued for the terminal; `message` says why, when its move failed.
    NothingQueued {
        message: Option<String>,
    },
    ShuttingDown,
    /// A result from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn messages_and_results_this_build_does_not_know_are_read_as_other() {
        let message: DaemonMessage = serde_json::from_value(json!({"type": "heartbeat", "at": 1})).unwrap();
        assert_eq!(message, DaemonMessage::Other);
        let result: DaemonMessage =
            serde_json::from_value(json!({"type": "result", "result": {"type": "merged", "count": 2}})).unwrap();
        assert_eq!(result, DaemonMessage::Result { result: Outcome::Other });
        let progress: DaemonMessage =
            serde_json::from_value(json!({"type": "progress", "progress": {"type": "typing"}})).unwrap();
        assert_eq!(
            progress,
            DaemonMessage::Progress {
                progress: Progress::Other
            }
        );
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let message: DaemonMessage = serde_json::from_value(json!({
            "type": "result",
            "result": {"type": "done", "reason": "nothing_to_do", "hint": "new"},
            "trace": "x",
        }))
        .unwrap();
        assert_eq!(
            message,
            DaemonMessage::Result {
                result: Outcome::Done {
                    reason: DoneReason::NothingToDo
                }
            }
        );
    }
}
