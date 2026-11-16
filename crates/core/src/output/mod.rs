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

use hotswap_protocol::accounts as api;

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
