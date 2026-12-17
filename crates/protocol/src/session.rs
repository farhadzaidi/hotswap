//! A session's turn end, and the verdict's reasons. The verdict itself is a result: `continue` or `done`.
//! Also the session a client holds while it runs it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::App;
use crate::request::Environment;

/// Recovery of one turn submitted through a client's own server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    Track,
    Limit,
    Retry,
    Confirm,
    Cancel,
}

/// A turn of a Claude Code or Codex session ended. The daemon may hold the request for hours, sending
/// progress, before its verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TurnEnded {
    /// `claude-code` or `codex`.
    pub app: App,
    pub session: Session,
    pub outcome: TurnOutcome,
    /// Whether the client waits for the verdict. Hosts leave it on; the hook client turns it off when its
    /// answer can't reach the session, and the daemon then follows up itself.
    #[serde(default = "waits_by_default")]
    pub waits: bool,
    /// The app's process that ran the hook, from the hook client only.
    #[serde(default)]
    pub app_pid: Option<u32>,
    /// A session whose environment bypasses the saved login gets `done` at once.
    #[serde(default)]
    pub environment: Option<Environment>,
}

const fn waits_by_default() -> bool {
    true
}

/// The session a turn ended in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Session {
    /// The session's ID; for Codex, the thread's.
    pub id: String,
    /// Read for its last 200 KB only, for usage-limit notes and Codex's limit markers.
    #[serde(default)]
    pub transcript_path: Option<String>,
    /// Shown in messages.
    #[serde(default)]
    pub cwd: Option<String>,
}

/// A session named by its ID alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionRef {
    /// The session's ID; for Codex, the thread's.
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    Completed,
    /// The turn failed at a usage limit.
    UsageLimit,
}

/// Why a session has nothing to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DoneReason {
    /// The recovery was superseded, cancelled or granted already. Never send again.
    RecoveryClosed,
    /// The turn ended normally, a Codex thread isn't due a continuation, or the session ran a turn since it
    /// reported this one, so its wake was dropped.
    NothingToDo,
    AutoSwapOff,
    /// Fewer than two saved logins.
    TooFewAccounts,
    /// No other account has room, and none comes back soon enough to wait for.
    NoAccountWithRoom,
    /// A wait ended and no account is back.
    NoAccountBack,
    /// hotswap can't identify the active login, so switching would lose it.
    CannotSwitchSafely,
    /// The switch failed; the log says why.
    SwitchFailed,
    /// The session was woken in the last 30 seconds.
    WokenRecently,
    AccountUnknown,
    /// The session's environment bypasses the saved login.
    SetupProblem,
    /// `waits` was off; the daemon follows up itself.
    HandedOff,
    /// A reason from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::request::Request;

    #[test]
    fn a_turn_end_waits_unless_told_otherwise() {
        let turn: TurnEnded = serde_json::from_value(json!({
            "app": "codex",
            "session": {"id": "t1"},
            "outcome": "completed",
        }))
        .unwrap();
        assert!(turn.waits);
        assert_eq!(turn.session.transcript_path, None);
        assert_eq!(turn.environment, None);
    }

    #[test]
    fn a_hold_names_its_session_as_a_turn_end_does() {
        let hold: Request = serde_json::from_value(json!({
            "type": "session.hold",
            "app": "codex",
            "session": {"id": "t1"},
        }))
        .unwrap();
        assert_eq!(
            hold,
            Request::SessionHold {
                app: App::Codex,
                session: SessionRef { id: "t1".into() },
            }
        );
    }

    #[test]
    fn an_unknown_turn_outcome_is_refused() {
        let turn = json!({"app": "codex", "session": {"id": "t1"}, "outcome": "crashed"});
        assert!(serde_json::from_value::<TurnEnded>(turn).is_err());
    }
}
