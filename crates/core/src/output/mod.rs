//! What hotswap shows: the fixed messages, the API's results as text, the list, and `doctor`'s report.
//! Only this module and `contract` use the API's types, and this one only to turn them into text.

pub mod checklist;
pub mod doctor;
pub mod install;
pub mod list;
pub mod messages;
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

/// The app's name in messages, for an app the API names.
pub(crate) fn app_name(app: api::App) -> &'static str {
    App::try_from(app).map_or("an app this hotswap doesn't know", App::as_str)
}

/// The app's name as people say it, for `doctor`'s headings.
pub(crate) fn product_name(app: App) -> &'static str {
    match app {
        App::ClaudeCode => "Claude Code",
        App::ClaudeDesktop => "Claude desktop app",
        App::Codex => "Codex",
    }
}

/// Why hotswap can't use an app here at all: the one notion of "this app isn't installed here", which
/// every command that shows an app's state says in the same words (`Absence::line`). Such an app has
/// nothing to check, set up, or sign in to, so a command says this and nothing else about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Absence<'a> {
    /// This OS lacks the app, as the daemon judged its setup: the problem's own words.
    NotAvailable(&'a str),
    /// The app isn't where the settings say, as the daemon judged its setup: the problem's own words.
    NotInstalled(&'a str),
    /// The app's command isn't installed where this client runs it.
    NoCommand(&'static str),
}

impl Absence<'_> {
    /// The line that says the app is absent, and why. It names the app, so it reads the same wherever it
    /// stands: under the app's heading, among another app's notes, or after `hotswap: `.
    pub(crate) fn line(self, app: App) -> String {
        match self {
            Absence::NotAvailable(problem) | Absence::NotInstalled(problem) => format!("{app}: {problem}"),
            Absence::NoCommand(command) => format!("{app} isn't installed ({})", no_command(command)),
        }
    }

    /// What `doctor` shows of the app instead of a section: one line, or nothing on an OS that can't have
    /// the app, where there is nothing to look at.
    pub(crate) fn heading(self, app: App) -> Option<String> {
        let name = product_name(app);
        match self {
            Absence::NotAvailable(_) => None,
            Absence::NotInstalled(_) => Some(format!("{name}: not installed")),
            Absence::NoCommand(command) => Some(format!("{name}: not installed ({})", no_command(command))),
        }
    }
}

/// Where hotswap looked for the app's command.
fn no_command(command: &str) -> String {
    format!("no {command} command on your PATH")
}

/// Whether, and why, the app is absent: from its setup problem, and from whether this client found its
/// command.
pub(crate) fn absence(app: App, problem: Option<&api::SetupProblem>, command_found: bool) -> Option<Absence<'_>> {
    let lacking = problem.and_then(|problem| match problem.code {
        SetupProblemCode::NotAvailable => Some(Absence::NotAvailable(&problem.message)),
        SetupProblemCode::NotInstalled => Some(Absence::NotInstalled(&problem.message)),
        _ => None,
    });
    absent(app, lacking, command_found)
}

/// The app's absence line, judged where this client runs without asking the daemon: from the setup problem
/// it read itself, which only the desktop app's place can give it, and from whether it found the command.
pub fn absence_here(app: App, problem: Option<&SetupProblem>, command_found: bool) -> Option<String> {
    let words = problem.map(ToString::to_string);
    absence_judged_here(app, problem, words.as_deref(), command_found).map(|absence| absence.line(app))
}

/// The absence a setup problem read here makes, with `words` as the problem's text.
pub(crate) fn absence_judged_here<'a>(
    app: App,
    problem: Option<&SetupProblem>,
    words: Option<&'a str>,
    command_found: bool,
) -> Option<Absence<'a>> {
    let lacking = match (problem, words) {
        (Some(SetupProblem::NotAvailable), Some(words)) => Some(Absence::NotAvailable(words)),
        (Some(SetupProblem::NotInstalled { .. }), Some(words)) => Some(Absence::NotInstalled(words)),
        _ => None,
    };
    absent(app, lacking, command_found)
}

/// The one judgment both take: a setup that says the app isn't here wins, as it names the reason, and
/// otherwise an app with a command is absent without it.
fn absent(app: App, lacking: Option<Absence<'_>>, command_found: bool) -> Option<Absence<'_>> {
    lacking.or_else(|| app.command().filter(|_| !command_found).map(Absence::NoCommand))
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
        let expected = "codex isn't installed (no codex command on your PATH)";
        assert_eq!(absent.as_deref(), Some(expected));
        assert_eq!(command_not_installed(App::Codex).as_deref(), Some(expected));
        assert_eq!(absence(App::Codex, None, true), None);
    }

    #[test]
    fn claude_code_without_claude_is_absent_and_says_what_to_do() {
        let absent = absence(App::ClaudeCode, None, false).map(|absence| absence.line(App::ClaudeCode));
        let expected = "claude-code isn't installed (no claude command on your PATH)";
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
            Some("codex isn't installed (no codex command on your PATH)")
        );
        assert_eq!(absence_here(App::Codex, None, true), None);
    }
}
