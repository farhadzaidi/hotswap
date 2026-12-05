//! The turn ends hotswap's hooks report, and facts about the session a hook ran in: whether its hooks are
//! off, whether it bypasses the saved login, whether it is headless, which session started it, and a
//! headless session's stop at a limit.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::model::{App, SessionId};
use crate::remote::command::CONFIG_VARIABLE;

/// The variable that holds a Claude Code session's ID in the environment of the processes it starts.
pub const SESSION_ID_VAR: &str = "CLAUDE_CODE_SESSION_ID";

/// The variable a host sets in the sessions it reports itself, so hotswap's hooks don't report them too.
pub const HOOKS_VAR: &str = "HOTSWAP_HOOKS";

/// The variable that says how a Claude Code session was started, which tells a headless one apart.
pub const ENTRYPOINT_VAR: &str = "CLAUDE_CODE_ENTRYPOINT";

/// The variable that holds the pid of the Claude Code process a hook runs under.
pub const APP_PID_VAR: &str = "CLAUDE_PID";

/// What `CLAUDE_CODE_ENTRYPOINT` says in a headless session's hooks.
const HEADLESS_ENTRYPOINT: &str = "sdk-cli";

/// Whether the session's hooks do nothing, from its [`HOOKS_VAR`].
pub fn hooks_off(hooks_var: Option<&str>) -> bool {
    hooks_var == Some("off")
}

/// Whether the session's environment makes the app bypass its saved login, so a hook has nothing to do.
/// `is_set` says whether a variable is set to something other than an empty value.
pub fn bypasses_saved_login(app: App, is_set: impl Fn(&str) -> bool) -> bool {
    !overrides(app, is_set).is_empty()
}

/// The variables set that make the app bypass its saved login.
pub fn overrides(app: App, is_set: impl Fn(&str) -> bool) -> Vec<&'static str> {
    let vars: &[&'static str] = match app {
        App::ClaudeCode => &[
            CONFIG_VARIABLE,
            "CLAUDE_CODE_OAUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
        ],
        App::ClaudeDesktop | App::Codex => &[],
    };
    vars.iter().copied().filter(|var| is_set(var)).collect()
}

/// Whether a session runs without a terminal UI (`claude -p` or an SDK run), from its hook's
/// `CLAUDE_CODE_ENTRYPOINT`.
pub fn is_headless(entrypoint: Option<&str>) -> bool {
    entrypoint == Some(HEADLESS_ENTRYPOINT)
}

/// The session that started a headless one, from the session ID in the headless process's starting
/// environment. That environment can hold the headless session's own ID, which names no starter.
pub fn starter(session_id_var: Option<&str>, own: &SessionId) -> Option<SessionId> {
    session_id_var
        .filter(|id| !id.is_empty() && own != id)
        .map(SessionId::from)
}

/// A turn end that hotswap's hooks report, named in the hook command by its argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEvent {
    /// A turn ended.
    Stop,
    /// A turn ended at a usage limit.
    StopFailure,
    /// A turn of the remote config's ended.
    RemoteStop,
    /// A turn of the remote config's ended at a usage limit.
    RemoteStopFailure,
}

impl HookEvent {
    const ALL: [HookEvent; 4] = [
        HookEvent::Stop,
        HookEvent::StopFailure,
        HookEvent::RemoteStop,
        HookEvent::RemoteStopFailure,
    ];

    /// The event a hook command's argument names, when the app has that hook. Codex has only a stop hook,
    /// the desktop app has none, and the remote config is Claude Code's.
    pub fn parse(app: App, arg: &str) -> Option<Self> {
        let event = Self::ALL.into_iter().find(|event| event.as_arg() == arg)?;
        match app {
            App::ClaudeCode => Some(event),
            App::Codex => (event == HookEvent::Stop).then_some(event),
            App::ClaudeDesktop => None,
        }
    }

    /// The event's argument in the hook command.
    pub const fn as_arg(self) -> &'static str {
        match self {
            HookEvent::Stop => "stop",
            HookEvent::StopFailure => "stop-failure",
            HookEvent::RemoteStop => "remote-stop",
            HookEvent::RemoteStopFailure => "remote-stop-failure",
        }
    }

    /// Whether the turn ended at a usage limit.
    pub const fn hit_limit(self) -> bool {
        matches!(self, HookEvent::StopFailure | HookEvent::RemoteStopFailure)
    }

    /// Whether the turn was the remote config's.
    pub const fn is_remote(self) -> bool {
        matches!(self, HookEvent::RemoteStop | HookEvent::RemoteStopFailure)
    }

    /// Whether the app's hook waits for its verdict. A headless session's exit code can't wake it, a switch
    /// may quit the Codex app that ran the hook, and moving sessions back from remote stops the one that ran
    /// it, so none of them waits: the daemon follows up itself.
    pub const fn waits(self, app: App, headless: bool) -> bool {
        match (app, self) {
            (_, HookEvent::RemoteStop | HookEvent::RemoteStopFailure) | (App::Codex, _) => false,
            (_, HookEvent::StopFailure) => !headless,
            (_, HookEvent::Stop) => true,
        }
    }
}

/// A headless Claude Code session that stopped at a usage limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadlessStop {
    pub session_id: SessionId,
    /// The session's working folder, when its hook said.
    pub cwd: Option<String>,
    pub at: Timestamp,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_code_bypasses_its_saved_login_with_any_of_its_override_variables_set() {
        for var in [
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
        ] {
            assert!(bypasses_saved_login(App::ClaudeCode, |name| name == var), "{var}");
        }
        assert!(!bypasses_saved_login(App::ClaudeCode, |name| name == "HOME"));
        assert!(!bypasses_saved_login(App::Codex, |_| true));
    }

    #[test]
    fn only_off_turns_the_hooks_off() {
        assert!(hooks_off(Some("off")));
        assert!(!hooks_off(Some("on")));
        assert!(!hooks_off(Some("")));
        assert!(!hooks_off(None));
    }

    #[test]
    fn only_the_sdk_entrypoint_is_headless() {
        assert!(is_headless(Some("sdk-cli")));
        assert!(!is_headless(Some("cli")));
        assert!(!is_headless(None));
    }

    #[test]
    fn every_event_parses_back_from_its_argument_for_claude_code() {
        for event in HookEvent::ALL {
            assert_eq!(HookEvent::parse(App::ClaudeCode, event.as_arg()), Some(event));
        }
        assert_eq!(HookEvent::parse(App::ClaudeCode, "Stop"), None);
        assert_eq!(HookEvent::parse(App::ClaudeCode, "nonsense"), None);
    }

    #[test]
    fn codex_has_only_the_stop_hook_and_the_desktop_app_none() {
        assert_eq!(HookEvent::parse(App::Codex, "stop"), Some(HookEvent::Stop));
        assert_eq!(HookEvent::parse(App::Codex, "stop-failure"), None);
        assert_eq!(HookEvent::parse(App::Codex, "remote-stop"), None);
        assert_eq!(HookEvent::parse(App::ClaudeDesktop, "stop"), None);
    }

    #[test]
    fn only_a_local_claude_code_turn_waits_and_a_headless_limit_does_not() {
        assert!(HookEvent::Stop.waits(App::ClaudeCode, true));
        assert!(HookEvent::StopFailure.waits(App::ClaudeCode, false));
        assert!(!HookEvent::StopFailure.waits(App::ClaudeCode, true));
        assert!(!HookEvent::Stop.waits(App::Codex, false));
        assert!(!HookEvent::RemoteStop.waits(App::ClaudeCode, false));
        assert!(!HookEvent::RemoteStopFailure.waits(App::ClaudeCode, false));
    }

    #[test]
    fn the_failure_events_hit_a_limit_and_the_remote_events_are_remote() {
        let facts = |event: HookEvent| (event.hit_limit(), event.is_remote());
        assert_eq!(facts(HookEvent::Stop), (false, false));
        assert_eq!(facts(HookEvent::StopFailure), (true, false));
        assert_eq!(facts(HookEvent::RemoteStop), (false, true));
        assert_eq!(facts(HookEvent::RemoteStopFailure), (true, true));
    }

    #[test]
    fn the_starter_is_the_session_id_that_is_not_the_headless_sessions_own() {
        let child = SessionId::from("child");
        assert_eq!(starter(Some("parent"), &child), Some(SessionId::from("parent")));
        assert_eq!(starter(Some("child"), &child), None);
        assert_eq!(starter(Some(""), &child), None);
        assert_eq!(starter(None, &child), None);
    }
}
