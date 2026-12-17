//! What a handler answers, in the engine's own terms. `api` turns each answer into the API's result.

use std::collections::BTreeMap;
use std::path::PathBuf;

use hotswap_core::model::{AccountKey, AccountName, App};
use hotswap_core::switching::Restore;
use hotswap_core::switching::new_login::StayReason;
use hotswap_core::switching::pick::Why;
use hotswap_core::usage::resets::Kind;
use jiff::Timestamp;

pub(crate) enum Answer {
    /// A switch to the account, or none because the app was on it already.
    Used(Used),
    Renamed {
        app: App,
        key: AccountKey,
        old: AccountName,
    },
    /// The app's saved login is gone, so the answer carries the name it had.
    Removed {
        app: App,
        key: AccountKey,
        name: AccountName,
    },
    ResetSpent(Spent),
    /// The saved `claude-code` logins whose unexpired token belongs to another account.
    Verified(Vec<AccountKey>),
    /// The settings as they are now.
    Settings,
    SignInStarted(SignInStarted),
    SignedIn {
        app: App,
        key: AccountKey,
        new_account: bool,
        warnings: Vec<Restore>,
        /// The account is out, and what auto-swap did about it.
        out: Option<OutAtSignIn>,
    },
    /// The sign-in worked, but the service hasn't confirmed the account yet.
    SignInUnconfirmed(App),
    SignInCancelled,
    ShuttingDown,
    /// A session's verdict: continue with the message, on the app's active account. `switched` says
    /// whether that account isn't the one the session last failed on, and `restart` whether the session
    /// needs a new app process to use it.
    Continue {
        app: App,
        message: String,
        account: AccountKey,
        switched: bool,
        restart: bool,
    },
    /// A session's verdict: nothing to do.
    Done(DoneReason),
}

/// Why a session has nothing to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DoneReason {
    /// The recovery was superseded, cancelled or granted already. Never send again.
    RecoveryClosed,
    /// The turn ended normally, a Codex thread isn't due a continuation, or the session ran a turn since it
    /// reported this one.
    NothingToDo,
    AutoSwapOff,
    TooFewAccounts,
    /// No account has room for the session now, and none comes back soon enough to wait for.
    NoAccountWithRoom,
    /// A wait ended and no account is back.
    NoAccountBack,
    /// The active login can't be identified, so a switch would lose it.
    CannotSwitchSafely,
    SwitchFailed,
    /// The session was woken moments ago.
    WokenRecently,
    AccountUnknown,
    /// The session's environment bypasses the saved login.
    SetupProblem,
    /// The client doesn't wait; the engine follows up itself.
    HandedOff,
}

/// Where a session's held verdict stands, sent to its client before the verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Progress {
    /// The wake goes out at `until`, once running sessions use the new login.
    Settling { until: Timestamp },
    /// Every account is out: the engine decides again at `until`, after the first account is back at
    /// `back_at`.
    Waiting { until: Timestamp, back_at: Timestamp },
}

/// A banked reset was spent: its id and kind, what the service says it cleared, and what followed.
#[derive(Debug)]
pub(crate) struct Spent {
    pub(crate) app: App,
    pub(crate) key: AccountKey,
    pub(crate) id: String,
    pub(crate) kind: Kind,
    pub(crate) cleared: Vec<String>,
    pub(crate) windows_reset: Option<u32>,
    pub(crate) room_back: RoomBack,
}

/// What followed a spent reset, as when an account comes back.
#[derive(Debug)]
pub(crate) struct RoomBack {
    pub(crate) active: AfterSpent,
    /// How many sessions' waits for an account ended.
    pub(crate) waits_ended: usize,
    /// How many Codex threads that stopped at a limit continue.
    pub(crate) threads_continuing: usize,
}

/// What the app's active account did after a spend.
#[derive(Debug)]
pub(crate) enum AfterSpent {
    /// Auto-swap is off, so nothing followed; the app stays on `on`, `None` when no saved login is active.
    AutoSwapOff { on: Option<AccountKey> },
    /// The app uses the account already, and it has room.
    AlreadyOn,
    /// The active account was out, or near its limit when not `active_out`, so the app switched to `to`.
    Switched {
        from: Option<AccountKey>,
        to: AccountKey,
        active_out: bool,
        warnings: Vec<Restore>,
    },
    /// The active account has room, or no saved login is active: the app stays, and the account the reset
    /// was spent on is ready when needed.
    Banked { on: Option<AccountKey> },
    /// The active account is out, and no other account has room.
    StayedOut { on: AccountKey },
    /// The switch to `to` failed, for the reason given.
    SwitchFailed {
        on: AccountKey,
        to: AccountKey,
        message: String,
    },
}

/// A new active login that is out: when it is back, and what auto-swap did about it.
#[derive(Debug)]
pub(crate) struct OutAtSignIn {
    /// The account that is out.
    pub(crate) key: AccountKey,
    pub(crate) back_at: Option<Timestamp>,
    pub(crate) then: AfterOut,
}

/// What the app did about a new active login that is out.
#[derive(Debug)]
pub(crate) enum AfterOut {
    Switched {
        to: AccountKey,
        /// What the switch stopped and couldn't bring back.
        warnings: Vec<Restore>,
    },
    Stayed(StayReason),
    /// The switch failed, for the reason given.
    SwitchFailed {
        message: String,
    },
}

/// What `use` and `next` did.
#[derive(Debug)]
pub(crate) enum Used {
    Switched {
        app: App,
        from: Option<AccountKey>,
        to: AccountKey,
        /// Why `next` chose the account; `None` for `use`.
        picked: Option<Why>,
        /// Sessions already running keep the account they started with.
        sessions_stay: bool,
        /// What the switch stopped and couldn't bring back.
        warnings: Vec<Restore>,
    },
    AlreadyOn {
        app: App,
        key: AccountKey,
    },
}

/// A sign-in under way: its ID, when it ends by itself, and what the client does.
pub(crate) struct SignInStarted {
    pub(crate) id: String,
    pub(crate) app: App,
    pub(crate) expires_at: Timestamp,
    pub(crate) step: SignInStep,
    /// What reopening the app at its sign-in screen couldn't bring back.
    pub(crate) warnings: Vec<Restore>,
}

/// The client's part of a sign-in.
pub(crate) enum SignInStep {
    /// Run a program where the person can follow it, with these variables added.
    Run {
        program: &'static str,
        args: Vec<String>,
        add_env: BTreeMap<String, PathBuf>,
    },
    /// The app is open at its sign-in screen.
    InApp,
}
