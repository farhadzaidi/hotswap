//! What a handler saw happen, in the engine's own terms, for the clients that follow events. Handlers put
//! notices in the outbox while they work, and `api` sends each one as the API's event after the step.

use hotswap_core::model::{AccountKey, App, SessionId};
use hotswap_core::remote::orchestrator::RestartReason;
use hotswap_core::switching::limit::LimitDecision;
use hotswap_core::usage::resets::Kind;
use jiff::Timestamp;

use crate::remote::{Moved, OrchestratorState};

#[derive(Debug)]
pub(crate) enum Notice {
    /// The app switched accounts. `from` is `None` when hotswap didn't know the outgoing login.
    Switched {
        app: App,
        from: Option<AccountKey>,
        to: AccountKey,
        trigger: Trigger,
    },
    /// A session hit a usage limit on `account`, and what hotswap decided.
    LimitHit {
        app: App,
        session: SessionId,
        account: Option<AccountKey>,
        decision: LimitDecision,
    },
    /// A session waits until `until`, after the first account is back at `back_at`.
    SessionWaiting {
        app: App,
        session: SessionId,
        until: Timestamp,
        back_at: Timestamp,
    },
    /// hotswap woke a session, or continued a Codex thread, on `account`.
    SessionResumed {
        app: App,
        session: SessionId,
        account: AccountKey,
    },
    /// A client spent the banked reset `id` of `account`.
    ResetSpent {
        app: App,
        account: AccountKey,
        id: String,
        kind: Kind,
    },
    /// Sessions were made remote, or a new one started.
    RemoteMoved { sessions: Vec<Moved> },
    /// Sessions were made local.
    RemoteMovedBack { trigger: MoveTrigger, sessions: Vec<Moved> },
    /// The orchestrator's state or link changed, and why the daemon restarted it, when it did.
    OrchestratorChanged {
        state: OrchestratorState,
        restart: Option<RestartReason>,
    },
}

/// What made sessions move back from the remote config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MoveTrigger {
    Command,
    UsageLimit,
}

/// Why an app switched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    /// A client asked: `accounts.use` or `accounts.next`.
    Command,
    SignIn,
    UsageLimit,
    EarlySwitch,
    /// The first account came back while a session waited.
    AccountBack,
}
