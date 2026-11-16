//! What hotswap refuses to do for a request, and the facts behind each refusal. `output::messages`
//! writes their words.

use std::path::PathBuf;

use jiff::Timestamp;

use crate::model::{AccountKey, AccountName, App, SignedOutReason};
use crate::remote::setup::{FolderProblem, RemoteAccount, SavedAccount};
use crate::service::SpendFailure;
use crate::settings::SettingsError;
use crate::setup::SetupProblem;
use crate::usage::resets::{Banked, Blocker, Which};

/// A request hotswap won't carry out, for a reason the user can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The app's setup bypasses the saved login, so hotswap won't change its accounts or logins.
    SetupProblem {
        app: App,
        problem: SetupProblem,
    },
    /// No saved login of the app has that name.
    NoSuchAccount {
        app: App,
        name: AccountName,
    },
    /// No saved login of the app has that account key.
    NoSuchKey {
        app: App,
        key: AccountKey,
    },
    /// Another account of the service already has the name.
    NameTaken {
        name: AccountName,
    },
    /// hotswap keeps the name for a command of its own.
    ReservedName {
        name: AccountName,
    },
    /// The account's saved login is signed out, so hotswap won't switch to it.
    SignedOut {
        app: App,
        name: AccountName,
        reason: SignedOutReason,
        email: Option<String>,
    },
    /// The login to remove is the one the app uses now.
    ActiveLogin {
        app: App,
        name: AccountName,
    },
    /// Choosing an account needs at least two saved logins.
    TooFewAccounts,
    /// Every other account is out: whether any of them is signed out, and when the first one is back.
    NoAccountWithRoom {
        app: App,
        any_signed_out: bool,
        first_back: Option<Timestamp>,
    },
    /// The app holding the login didn't quit in time.
    AppDidNotQuit {
        app: App,
    },
    /// The app's current login couldn't be saved, so nothing changed.
    CannotSaveLogin {
        app: App,
    },
    /// The service hasn't confirmed whose a new login is, so it isn't installed.
    AccountUnconfirmed {
        app: App,
    },
    /// A new Codex login is an API-key login.
    ApiKeyLogin,
    /// `codex login` exited without leaving a login.
    NoCodexLogin,
    /// No sign-in with that ID is under way: it never began, or it ended.
    NoSuchSignIn,
    /// A setting breaks a rule.
    Setting(SettingsError),
    /// The desktop app can't spend banked resets; they belong to the account, which Claude Code can spend.
    DesktopResets,
    /// The desktop app has no sessions for a client to hold.
    DesktopSessions,
    /// No app that spends resets has a saved account by that name or key.
    NoMatchingAccount {
        account: String,
    },
    /// The name is saved for both apps that spend resets, so the request must name one.
    AmbiguousAccount {
        account: String,
    },
    /// The account's usage or banked resets can't be read now.
    ResetsUnknown {
        name: AccountName,
    },
    NoResets {
        name: AccountName,
    },
    /// No reset of the account has the id, or is of the kind, asked for; `banked` is what it holds, boxed to
    /// keep every refusal small.
    NoSuchReset {
        name: AccountName,
        asked: Which,
        banked: Box<Banked>,
    },
    /// The reset asked for, or every reset of the kind, can't be used now, for these reasons.
    ResetNotUsable {
        name: AccountName,
        asked: Which,
        blockers: Vec<Blocker>,
        banked: Box<Banked>,
    },
    /// The service answered a spend but spent nothing.
    ResetRefused {
        name: AccountName,
        answer: String,
        reason: Option<String>,
    },
    /// The request to spend failed.
    ResetFailed {
        name: AccountName,
        failure: SpendFailure,
    },
    /// A remote request hotswap won't carry out.
    Remote(RemoteRefusal),
}

/// A remote request hotswap won't carry out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteRefusal {
    /// Remote isn't set up, or, with `needs_sign_in`, it is but its config isn't signed in.
    NotSetUp { needs_sign_in: bool },
    /// No running session has that name; `running` are the lines of those that do.
    NoSuchSession { name: String, running: Vec<String> },
    /// The name matches several sessions; `matches` are their lines.
    AmbiguousSession { name: String, matches: Vec<String> },
    /// The session is the orchestrator, which hotswap keeps running.
    OrchestratorSession { session: String },
    /// The request comes from inside the orchestrator, which it would stop.
    InsideOrchestrator,
    /// The folder can't hold the orchestrator or a new remote session.
    FolderRefused { folder: PathBuf, why: FolderProblem },
    /// The remote config has a `projects` folder of its own, so it wouldn't share your conversations.
    ProjectsFolder { path: PathBuf },
    /// The permission mode isn't one Claude Code knows.
    PermissionMode { given: String },
    /// Setup needs a saved account to sign the remote config in to: none was named, or `given` isn't one.
    AccountNeeded {
        given: Option<String>,
        accounts: Vec<SavedAccount>,
    },
    /// The account isn't a reserve account, and the request didn't confirm it.
    NotReserve { account: Box<SavedAccount> },
    /// The remote config is signed in to another account than the one asked for.
    OtherAccount {
        signed_in: Box<RemoteAccount>,
        asked: Box<SavedAccount>,
    },
    /// The sign-in ended on another account, which hotswap signed out again.
    WrongAccount {
        expected: Box<SavedAccount>,
        got: Box<RemoteAccount>,
    },
    /// The sign-in ended without a login.
    SignInIncomplete,
    /// A process of remote didn't stop, so `remote remove` removed nothing else.
    DidNotStop { what: String },
}

impl From<RemoteRefusal> for Refusal {
    fn from(refusal: RemoteRefusal) -> Self {
        Refusal::Remote(refusal)
    }
}
