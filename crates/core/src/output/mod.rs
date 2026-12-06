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
    /// The app's command, which it needs, isn't installed where this client runs it.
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
                    "{app} isn't installed: {}; install it to use {app} with hotswap",
                    no_command(command)
                )
            }
        }
    }
}

/// That the command isn't where this client looked, which is the person's `PATH` and the places their
/// settings name.
pub(crate) fn no_command(command: &str) -> String {
    format!("there's no {command} command on your PATH")
}

/// Whether, and why, the app is absent: from its setup problem, and from whether this client found its
/// command.
pub(crate) fn absence(app: App, problem: Option<&api::SetupProblem>, command_found: bool) -> Option<Absence<'_>> {
    match problem {
        Some(problem)
            if matches!(
                problem.code,
                SetupProblemCode::NotInstalled | SetupProblemCode::NotAvailable
            ) =>
        {
            Some(Absence::Setup(&problem.message))
        }
        _ => app
            .command()
            .filter(|_| app.needs_its_command() && !command_found)
            .map(Absence::NoCommand),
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
    fn claude_code_is_never_absent_for_want_of_claude_but_signing_in_says_it_isnt_installed() {
        assert_eq!(absence(App::ClaudeCode, None, false), None);
        assert_eq!(
            command_not_installed(App::ClaudeCode).as_deref(),
            Some(
                "claude-code isn't installed: there's no claude command on your PATH; install it to use claude-code \
                 with hotswap"
            )
        );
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
    }
}
