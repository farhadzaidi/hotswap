//! Each app's setup, the setup problem that stops hotswap managing the app, hotswap's entries in the
//! apps' hook files and the path they run hotswap by, how `uninstall` removes hotswap itself, Claude Code's
//! approved session moves, and where hotswap's background service stands.

pub mod account_moves;
pub mod hook_files;
pub mod program;
pub mod removal;

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::installed::Reach;
use crate::model::App;
use crate::session;

/// What an app's own files say about its setup. Claude Code's setup lies in the variables set where it
/// runs, which only a client can see, so its files say nothing here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setup {
    ClaudeCode,
    /// Where the settings say the desktop app is, or `None` on an OS without it, and whether it is there.
    ClaudeDesktop {
        path: Option<String>,
        installed: bool,
    },
    /// Where Codex's `config.toml` says to keep logins.
    Codex {
        credentials_store: Option<String>,
    },
}

/// Why hotswap won't manage an app: its setup bypasses the saved login, or can't be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetupProblem {
    /// These variables are set where Claude Code runs.
    Environment(Vec<String>),
    /// The desktop app isn't where the settings say.
    NotInstalled { path: String },
    /// The desktop app isn't made for this OS.
    NotAvailable,
    /// Codex keeps its logins in the keyring.
    Keyring,
    /// The app's setup couldn't be read, for this reason.
    Unreadable(String),
}

impl SetupProblem {
    /// Whether the problem is that the app isn't here at all, rather than a setup to fix: then the app is
    /// absent, and every command says so in the same words (`output::Absence`). The API's codes for these
    /// are `not_installed` and `not_available`.
    pub fn means_absent(&self) -> bool {
        matches!(self, SetupProblem::NotInstalled { .. } | SetupProblem::NotAvailable)
    }

    /// Whether the problem refuses a change that acts on the app this far. An absent app has no login to
    /// act on, but hotswap's records of it outlive it, so its absence refuses only what acts on its live
    /// login. Any other problem refuses every change: the app is there, and bypasses the saved login.
    pub fn refuses(&self, reach: Reach) -> bool {
        reach.needs_the_app() || !self.means_absent()
    }
}

/// The app's setup problem, from what its files say (or why they couldn't be read) and from the names of
/// the variables set where the client runs it.
pub fn problem(setup: &Result<Setup, String>, set_variables: &[String]) -> Option<SetupProblem> {
    let setup = match setup {
        Ok(setup) => setup,
        Err(reason) => return Some(SetupProblem::Unreadable(reason.clone())),
    };
    match setup {
        Setup::ClaudeCode => {
            let set = session::hook::overrides(App::ClaudeCode, |name| {
                set_variables.iter().any(|variable| variable == name)
            });
            (!set.is_empty()).then(|| SetupProblem::Environment(set.into_iter().map(str::to_owned).collect()))
        }
        Setup::ClaudeDesktop { installed: true, .. } => None,
        Setup::ClaudeDesktop {
            path: Some(path),
            installed: false,
        } => Some(SetupProblem::NotInstalled { path: path.clone() }),
        Setup::ClaudeDesktop {
            path: None,
            installed: false,
        } => Some(SetupProblem::NotAvailable),
        Setup::Codex { credentials_store } => {
            (credentials_store.as_deref() == Some("keyring")).then_some(SetupProblem::Keyring)
        }
    }
}

/// The problem in the words `list`, `doctor`, and the refusals use, with what fixes it where something can.
impl fmt::Display for SetupProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SetupProblem::Environment(variables) => match variables.as_slice() {
                [one] => write!(
                    f,
                    "{one} is set, so Claude Code ignores your saved accounts; unset it to let hotswap switch \
                     Claude Code"
                ),
                many => write!(
                    f,
                    "{} are set, so Claude Code ignores your saved accounts; unset them to let hotswap switch \
                     Claude Code",
                    many.join(", ")
                ),
            },
            SetupProblem::NotInstalled { path } => write!(f, "not installed at {path}"),
            SetupProblem::NotAvailable => f.write_str("not available on this OS"),
            SetupProblem::Keyring => write!(
                f,
                "Codex keeps its login in the system keyring, which hotswap can't switch; remove \
                 cli_auth_credentials_store = \"keyring\" from Codex's config.toml"
            ),
            SetupProblem::Unreadable(reason) => f.write_str(reason),
        }
    }
}

/// Where the background service stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    /// Installed, and loaded by the service manager when `loaded`.
    Installed {
        loaded: bool,
    },
    NotInstalled,
    /// Installed for another hotswap home (`HOTSWAP_HOME`), so it runs that home's daemon, not this one's.
    OtherHome,
    /// This OS has no background service yet.
    Unsupported,
    /// The OS has one, but this system has no service manager to run it, as Linux without systemd.
    NoServiceManager,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn problem_text(setup: &Result<Setup, String>, set_variables: &[&str]) -> Option<String> {
        problem(setup, &names(set_variables)).map(|problem| problem.to_string())
    }

    #[test]
    fn an_absent_app_refuses_only_what_acts_on_its_live_login_and_other_problems_refuse_every_change() {
        let absent = SetupProblem::NotAvailable;
        assert!(absent.refuses(Reach::LiveLogin));
        assert!(!absent.refuses(Reach::Records));
        let elsewhere = SetupProblem::NotInstalled {
            path: String::from("/Applications/Claude.app"),
        };
        assert!(!elsewhere.refuses(Reach::Records));
        for problem in [
            SetupProblem::Keyring,
            SetupProblem::Environment(names(&["ANTHROPIC_API_KEY"])),
        ] {
            assert!(problem.refuses(Reach::LiveLogin), "{problem}");
            assert!(problem.refuses(Reach::Records), "{problem}");
        }
    }

    #[test]
    fn claude_code_has_a_problem_when_the_client_names_an_override_variable() {
        let code = Ok(Setup::ClaudeCode);
        assert_eq!(
            problem_text(&code, &["HOME", "ANTHROPIC_API_KEY"]).as_deref(),
            Some(
                "ANTHROPIC_API_KEY is set, so Claude Code ignores your saved accounts; unset it to let hotswap \
                 switch Claude Code"
            )
        );
        assert_eq!(
            problem_text(&code, &["ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR"]).as_deref(),
            Some(
                "CLAUDE_CONFIG_DIR, ANTHROPIC_API_KEY are set, so Claude Code ignores your saved accounts; unset \
                 them to let hotswap switch Claude Code"
            )
        );
        assert_eq!(problem(&code, &names(&["HOME", "PATH"])), None);
        assert_eq!(problem(&code, &[]), None);
    }

    #[test]
    fn the_variables_matter_only_for_claude_code() {
        let codex = Ok(Setup::Codex {
            credentials_store: Some("file".into()),
        });
        assert_eq!(problem(&codex, &names(&["ANTHROPIC_API_KEY"])), None);
    }

    #[test]
    fn codex_has_a_problem_only_when_it_keeps_logins_in_the_keyring() {
        let store = |store: Option<&str>| {
            Ok(Setup::Codex {
                credentials_store: store.map(str::to_owned),
            })
        };
        assert_eq!(problem(&store(Some("keyring")), &[]), Some(SetupProblem::Keyring));
        assert_eq!(
            SetupProblem::Keyring.to_string(),
            "Codex keeps its login in the system keyring, which hotswap can't switch; remove \
             cli_auth_credentials_store = \"keyring\" from Codex's config.toml"
        );
        assert_eq!(problem(&store(Some("file")), &[]), None);
        assert_eq!(problem(&store(None), &[]), None);
    }

    #[test]
    fn the_desktop_app_has_a_problem_when_it_is_missing() {
        let desktop = |path: Option<&str>, installed| {
            Ok(Setup::ClaudeDesktop {
                path: path.map(str::to_owned),
                installed,
            })
        };
        assert_eq!(
            problem_text(&desktop(Some("/Applications/Claude.app"), false), &[]).as_deref(),
            Some("not installed at /Applications/Claude.app")
        );
        assert_eq!(
            problem_text(&desktop(None, false), &[]).as_deref(),
            Some("not available on this OS")
        );
        assert_eq!(problem(&desktop(Some("/Applications/Claude.app"), true), &[]), None);
    }

    #[test]
    fn a_setup_that_could_not_be_read_is_a_problem_too() {
        assert_eq!(
            problem_text(&Err(String::from("config.toml is malformed")), &[]).as_deref(),
            Some("config.toml is malformed")
        );
    }
}
