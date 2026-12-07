//! What hotswap shows: the fixed messages, the API's results as text, the list, and `doctor`'s report.
//! Only this module and `contract` use the API's types, and this one only to turn them into text.

pub mod checklist;
pub mod doctor;
pub mod install;
pub mod list;
pub mod messages;
pub mod remote;
pub mod reset;
pub mod results;
pub mod style;

use hotswap_protocol::accounts::{self as api, SetupProblemCode};

use crate::model::App;
use crate::setup::SetupProblem;

/// A command's lines, and whether the command fails once they are printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printout {
    pub lines: Vec<String>,
    pub failed: bool,
}

/// How every view marks a reserve account: ` · reserve` after a status word, or `reserve` alone.
pub(crate) fn reserve_mark(after_word: bool) -> &'static str {
    if after_word { " · reserve" } else { "reserve" }
}

/// The app's name in messages, for an app the API names.
pub(crate) fn app_name(app: api::App) -> &'static str {
    App::try_from(app).map_or("an app this hotswap doesn't know", App::as_str)
}

/// Why hotswap can't use an app here at all: the one notion of "this app isn't installed here", which
/// every command that shows an app's state says in the same words (`Absence::line`). Such an app has
/// nothing to check, set up, or sign in to, so a command says this and nothing else about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Absence<'a> {
    /// This OS lacks the app, or it isn't where the settings say, as the daemon judged its setup: the
    /// problem's own words.
    Setup(&'a str),
    /// The app's command isn't installed where this client runs it.
    NoCommand(&'static str),
}

impl Absence<'_> {
    /// The line that says the app is absent, and why. It names the app, so it reads the same wherever it
    /// stands: under the app's heading, among another app's notes, or after `hotswap: `.
    pub(crate) fn line(self, app: App) -> String {
        match self {
            Absence::Setup(problem) => format!("{app}: {problem}"),
            Absence::NoCommand(command) => {
                format!(
                    "{app} isn't installed: there's no {command} command on your PATH; install it to use {app} with hotswap"
                )
            }
        }
    }
}

/// Whether, and why, the app is absent: from its setup problem, and from whether this client found its
/// command.
pub(crate) fn absence(app: App, problem: Option<&api::SetupProblem>, command_found: bool) -> Option<Absence<'_>> {
    let lacking = problem
        .filter(|problem| {
            matches!(
                problem.code,
                SetupProblemCode::NotInstalled | SetupProblemCode::NotAvailable
            )
        })
        .map(|problem| problem.message.as_str());
    absent(app, lacking, command_found)
}

/// The app's absence line, judged where this client runs without asking the daemon: from the setup problem
/// it read itself, which only the desktop app's place can give it, and from whether it found the command.
pub fn absence_here(app: App, problem: Option<&SetupProblem>, command_found: bool) -> Option<String> {
    let lacking = problem
        .filter(|problem| problem.means_absent())
        .map(ToString::to_string);
    absent(app, lacking.as_deref(), command_found).map(|absence| absence.line(app))
}

/// The one judgment both take: a setup that says the app isn't here wins, as it names the reason, and
/// otherwise an app with a command is absent without it.
fn absent(app: App, lacking: Option<&str>, command_found: bool) -> Option<Absence<'_>> {
    match lacking {
        Some(problem) => Some(Absence::Setup(problem)),
        None => app.command().filter(|_| !command_found).map(Absence::NoCommand),
    }
}

/// What a command that runs the app's own command says when that command isn't there, as signing in does:
/// the app's absence line, for an app that has a command.
pub fn command_not_installed(app: App) -> Option<String> {
    app.command().map(|command| Absence::NoCommand(command).line(app))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(code: SetupProblemCode, message: &str) -> api::SetupProblem {
        api::SetupProblem {
            code,
            message: message.to_owned(),
        }
    }

    #[test]
    fn codex_without_its_command_is_absent_and_says_what_to_do() {
        let absent = absence(App::Codex, None, false).map(|absence| absence.line(App::Codex));
        let expected = "codex isn't installed: there's no codex command on your PATH; install it to use codex with \
                        hotswap";
        assert_eq!(absent.as_deref(), Some(expected));
        assert_eq!(command_not_installed(App::Codex).as_deref(), Some(expected));
        assert_eq!(absence(App::Codex, None, true), None);
    }

    #[test]
    fn claude_code_without_claude_is_absent_and_says_what_to_do() {
        let absent = absence(App::ClaudeCode, None, false).map(|absence| absence.line(App::ClaudeCode));
        let expected = "claude-code isn't installed: there's no claude command on your PATH; install it to use \
                        claude-code with hotswap";
        assert_eq!(absent.as_deref(), Some(expected));
        assert_eq!(command_not_installed(App::ClaudeCode).as_deref(), Some(expected));
        assert_eq!(absence(App::ClaudeCode, None, true), None);
    }

    #[test]
    fn a_desktop_app_that_isnt_here_is_absent_in_its_setup_problems_words() {
        let lacking = problem(SetupProblemCode::NotAvailable, "not available on this OS");
        assert_eq!(
            absence(App::ClaudeDesktop, Some(&lacking), true).map(|absence| absence.line(App::ClaudeDesktop)),
            Some(String::from("claude-desktop: not available on this OS"))
        );
        let elsewhere = problem(
            SetupProblemCode::NotInstalled,
            "not installed at /Applications/Claude.app",
        );
        assert!(absence(App::ClaudeDesktop, Some(&elsewhere), true).is_some());
        assert_eq!(command_not_installed(App::ClaudeDesktop), None);
    }

    #[test]
    fn a_setup_problem_that_can_be_fixed_is_no_absence() {
        let keyring = problem(SetupProblemCode::Keyring, "CODEX_HOME stores logins in the keyring");
        assert_eq!(absence(App::Codex, Some(&keyring), true), None);
        assert_eq!(absence_here(App::Codex, Some(&SetupProblem::Keyring), true), None);
    }

    #[test]
    fn judged_without_the_daemon_an_absent_app_has_the_same_line_as_in_the_list() {
        let elsewhere = SetupProblem::NotInstalled {
            path: String::from("/Applications/Claude.app"),
        };
        assert_eq!(
            absence_here(App::ClaudeDesktop, Some(&elsewhere), true).as_deref(),
            Some("claude-desktop: not installed at /Applications/Claude.app")
        );
        assert_eq!(
            absence_here(App::ClaudeDesktop, Some(&SetupProblem::NotAvailable), true).as_deref(),
            Some("claude-desktop: not available on this OS")
        );
        assert_eq!(absence_here(App::ClaudeDesktop, None, true), None);
        assert_eq!(
            absence_here(App::Codex, None, false).as_deref(),
            Some("codex isn't installed: there's no codex command on your PATH; install it to use codex with hotswap")
        );
        assert_eq!(absence_here(App::Codex, None, true), None);
    }
}
