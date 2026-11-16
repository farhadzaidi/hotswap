//! Why a request failed: a code to react to, the message to show, and the facts some codes carry.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::accounts::{App, ResetKind, Resets, SetupProblem, SignedOutReason, UnusableReason};
use crate::remote::AccountChoice;
use crate::time::Time;

/// A request the daemon didn't carry out.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize, JsonSchema)]
#[error("{message}")]
pub struct ApiError {
    pub code: ErrorCode,
    /// What the CLI prints. It can name a `hotswap` command.
    pub message: String,
    /// The facts behind the codes that have them; its `type` is the code.
    pub details: Option<ErrorDetails>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// A message or field is malformed or missing.
    BadRequest,
    /// The daemon doesn't know the request kind; it may be older than the client.
    UnknownRequest,
    /// The client speaks another API version.
    UnsupportedVersion,
    /// The app or option can't do this.
    NotSupported,
    /// The app's setup bypasses the saved login.
    SetupProblem,
    /// No saved login of the app has that key or name.
    NoSuchAccount,
    /// Another account of the service has that name.
    NameTaken,
    /// The account's login no longer works.
    SignedOut,
    /// The login to remove is the one the app uses now.
    ActiveLogin,
    /// Choosing needs at least two saved logins.
    TooFewAccounts,
    /// Every other account is out or signed out.
    NoAccountWithRoom,
    /// The app didn't quit within 20 seconds.
    AppDidNotQuit,
    /// The current login can't be saved, so nothing changed.
    CannotSaveLogin,
    /// A Codex sign-in's account couldn't be confirmed; nothing was installed.
    AccountUnconfirmed,
    /// Codex signed in with an API key; hotswap manages ChatGPT logins only.
    ApiKeyLogin,
    /// The sign-in's command left no login.
    SignInFailed,
    /// The sign-in ID is unknown, or the sign-in ended.
    NoSuchSignIn,
    /// A setting's value is out of range.
    InvalidSetting,
    /// The name is saved for both apps that spend banked resets; name the app.
    AmbiguousAccount,
    /// The account's usage or banked resets can't be read now.
    ResetsUnknown,
    /// The account holds no banked resets.
    NoResets,
    /// No banked reset of the account has that id, or is of that kind.
    NoSuchReset,
    /// The reset, or every reset of the kind, can't be used now.
    ResetNotUsable,
    /// The service answered the spend but spent nothing.
    ResetRefused,
    /// The request to spend failed; the reset may have been spent.
    ResetFailed,
    /// Remote isn't set up, or its config isn't signed in yet.
    RemoteNotSetUp,
    /// No running session has that name.
    NoSuchSession,
    /// The name matches several running sessions.
    AmbiguousSession,
    /// The session is the orchestrator, which hotswap keeps running.
    OrchestratorSession,
    /// The request comes from inside the orchestrator, which it would stop.
    InsideOrchestrator,
    /// The folder can't hold the orchestrator or a new remote session.
    FolderRefused,
    /// The remote config has a `projects` folder of its own.
    RemoteProjectsFolder,
    /// Setup needs a saved account to sign the remote config in to.
    RemoteAccountNeeded,
    /// The account isn't a reserve account, and the request didn't confirm it.
    RemoteAccountNotReserve,
    /// The remote config is signed in to another account.
    RemoteOtherAccount,
    /// The sign-in ended on another account, which hotswap signed out.
    WrongRemoteAccount,
    /// The sign-in ended without a login.
    RemoteSignInIncomplete,
    /// A process of remote didn't stop, so nothing else was removed.
    RemoteDidNotStop,
    /// The daemon stopped before it answered.
    ShuttingDown,
    /// Something failed inside hotswap; its log says what.
    Internal,
    /// A code from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// Why a folder can't hold the orchestrator or a new remote session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FolderProblem {
    /// Claude Code never saves folder trust in the home folder.
    Home,
    /// Claude Code doesn't trust the folder or one above it.
    Untrusted,
    /// The request named no folder, and none was kept.
    NotGiven,
    /// There is no folder at that path.
    NotAFolder,
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// The facts behind an error, by its code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ErrorDetails {
    BadRequest {
        /// The field that is malformed or missing.
        field: String,
    },
    UnsupportedVersion {
        /// The version the daemon speaks.
        api_version: u32,
    },
    SetupProblem {
        app: App,
        problem: SetupProblem,
    },
    SignedOut {
        reason: SignedOutReason,
        email: Option<String>,
    },
    NoAccountWithRoom {
        /// When the first account is back, when that is known.
        first_back_at: Option<Time>,
        any_signed_out: bool,
    },
    AmbiguousAccount {
        /// The apps the name is saved for.
        apps: Vec<App>,
    },
    NoSuchReset {
        /// The kind asked for, when the request named one.
        kind: Option<ResetKind>,
        /// The id asked for, when the request named one.
        reset_id: Option<String>,
        /// The account's resets, to choose another from.
        // Boxed, so every error stays small.
        resets: Box<Resets>,
    },
    ResetNotUsable {
        reasons: Vec<UnusableReason>,
        /// The account's resets; `null` from a daemon older than this field.
        resets: Option<Box<Resets>>,
    },
    ResetRefused {
        /// What the service answered, such as `cooldown` or `nothing_to_reset`.
        answer: String,
        reason: Option<String>,
    },
    NoSuchSession {
        /// The running sessions, each as `<name> (<short id>)`, or its short ID alone without a name.
        running: Vec<String>,
    },
    AmbiguousSession {
        /// The sessions the name matches, as above.
        matches: Vec<String>,
    },
    FolderRefused {
        folder: String,
        why: FolderProblem,
    },
    RemoteAccountNeeded {
        /// The name the request gave, which no saved account has; `null` when it gave none.
        given: Option<String>,
        /// The saved `claude-code` accounts to choose from.
        accounts: Vec<AccountChoice>,
    },
    RemoteAccountNotReserve {
        account: AccountChoice,
    },
    // Boxed, so every error stays small.
    RemoteOtherAccount {
        signed_in: Box<AccountChoice>,
        asked: Box<AccountChoice>,
    },
    WrongRemoteAccount {
        expected: Box<AccountChoice>,
        got: Box<AccountChoice>,
    },
    /// Details from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_error_reads_as_its_message() {
        let error = ApiError {
            code: ErrorCode::TooFewAccounts,
            message: "Add another account first.".into(),
            details: None,
        };
        assert_eq!(error.to_string(), "Add another account first.");
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            json!({"code": "too_few_accounts", "message": "Add another account first.", "details": null})
        );
    }

    #[test]
    fn an_unknown_code_and_its_details_still_read() {
        let error: ApiError = serde_json::from_value(json!({
            "code": "quota_exceeded",
            "message": "Try later.",
            "details": {"type": "quota_exceeded", "retry_at": "2026-11-12T16:00:00Z"},
        }))
        .unwrap();
        assert_eq!(error.code, ErrorCode::Other);
        assert_eq!(error.details, Some(ErrorDetails::Other));
        assert_eq!(error.message, "Try later.");
    }
}
