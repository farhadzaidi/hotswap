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

/// Why hotswap can't use an app here at all. Such an app has nothing to check, set up, or sign in to, so
/// `doctor` and `install` say this and nothing else about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Absence<'a> {
    /// This OS lacks the app, or it isn't where the settings say, as the daemon judged its setup.
    Setup(&'a api::SetupProblem),
    /// The app's command, which it needs, isn't installed where this client runs it.
    NoCommand(&'static str),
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
            Some(Absence::Setup(problem))
        }
        _ => app
            .command()
            .filter(|_| app.needs_its_command() && !command_found)
            .map(Absence::NoCommand),
    }
}
