//! What a subscriber hears after its snapshot. `app_changed` and `settings_changed` keep its copy
//! current; the rest say what happened, for notifications and activity lists.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::{AccountId, App, AppEntry, SignedOutReason, SpentReset};
use crate::remote::{MoveTrigger, MovedSession, Orchestrator, OrchestratorRestart};
use crate::settings::SettingsView;
use crate::time::Time;

/// One event, numbered within its subscription.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventEnvelope {
    /// Counts the subscription's events from 1.
    pub seq: u64,
    pub at: Time,
    pub event: Event,
}

/// Something that changed or happened. Sessions in events include every client's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// Anything in an app's entry changed, including by time alone. It replaces the entry.
    AppChanged {
        entry: AppEntry,
    },
    SettingsChanged {
        settings: SettingsView,
    },
    /// An app switched accounts.
    Switched {
        app: App,
        from: Option<AccountId>,
        to: AccountId,
        trigger: SwitchTrigger,
    },
    /// hotswap saved an account it didn't know, from any sign-in.
    AccountSaved {
        app: App,
        account: AccountId,
    },
    /// A saved login stopped working.
    SignedOut {
        app: App,
        account: AccountId,
        reason: SignedOutReason,
        message: String,
    },
    /// An account that was out has room again.
    AccountBack {
        app: App,
        account: AccountId,
    },
    /// A session hit a usage limit.
    LimitHit {
        app: App,
        session_id: String,
        /// The account it hit the limit on, when hotswap knows it.
        account: Option<AccountId>,
        decision: LimitDecision,
        /// The log's wording.
        reason: String,
    },
    /// A session waits for the first account back.
    SessionWaiting {
        app: App,
        session_id: String,
        /// When the daemon decides again.
        until: Time,
        back_at: Time,
    },
    /// hotswap woke a session or continued a Codex thread.
    SessionResumed {
        app: App,
        session_id: String,
        account: AccountId,
    },
    /// A client spent one of the account's banked resets.
    ResetSpent {
        app: App,
        account: AccountId,
        reset: SpentReset,
    },
    /// Sessions were made remote; a client asked.
    RemoteMoved {
        sessions: Vec<MovedSession>,
    },
    /// Sessions were made local.
    RemoteMovedBack {
        trigger: MoveTrigger,
        sessions: Vec<MovedSession>,
    },
    /// The orchestrator's state or link changed. `restart` says why the daemon restarted it, when it did.
    OrchestratorChanged {
        orchestrator: Orchestrator,
        restart: Option<OrchestratorRestart>,
    },
    /// The daemon is stopping; the connection closes next.
    DaemonStopping,
    /// An event from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

impl Event {
    /// Every event kind, in the order the API reference lists them.
    pub const KINDS: [&'static str; 14] = [
        "app_changed",
        "settings_changed",
        "switched",
        "account_saved",
        "signed_out",
        "account_back",
        "limit_hit",
        "session_waiting",
        "session_resumed",
        "reset_spent",
        "remote_moved",
        "remote_moved_back",
        "orchestrator_changed",
        "daemon_stopping",
    ];
}

/// Why an app switched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SwitchTrigger {
    /// A client asked.
    Command,
    SignIn,
    UsageLimit,
    EarlySwitch,
    /// The first account came back while sessions waited.
    AccountBack,
    /// A trigger from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// What hotswap did about a usage limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LimitDecision {
    Stay,
    Switch,
    Wait,
    /// A decision from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}
