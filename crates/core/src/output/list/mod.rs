//! The list: the API's accounts snapshot laid out as lines of text. The Claude apps share a section, with
//! one row per account; the notes and the order of the rows follow from the snapshot's values alone.
//!
//! An account takes two lines, its name over its email, with its status and its window bars beside them;
//! a third for Fable's allowance, when it has one; then another app's differing reading, and its banked
//! resets. Every column lines up across sections. `reset list` is a second view of the same snapshot.
//!
//! `rows` groups the snapshot into sections and rows, `layout` lays each row out in columns, `bars` draws a
//! reading, `resets` words the banked resets, and `reset_list` is the resets view.

mod bars;
mod layout;
mod reset_list;
mod resets;
mod rows;
#[cfg(test)]
mod tests;

use hotswap_protocol::accounts::Accounts;
use jiff::Timestamp;
use jiff::tz::TimeZone;

pub(crate) use self::bars::short_usage;
use self::layout::{RowLines, Widths};
pub use self::reset_list::render_resets;
pub(crate) use self::resets::{Held, Holder, ResetTable, and_list, clears_names, kind_word, wrap_parts};
use self::rows::{Row, sorted_sections};
use crate::model::App;
use crate::output::style::{Cell, Color, Style};

const BAR_CELLS: u32 = 12;
/// The label of the bar for Fable's own weekly allowance.
const FABLE_LABEL: &str = "fable";
/// The bars' labels are at least this wide, so `5h` and `wk` keep two spaces before their bars.
const LABEL_WIDTH: usize = 3;
/// Every line of a row starts this far in.
const INDENT: &str = "  ";
/// The columns a line of the list and `reset list` fits in, on a common terminal.
pub(crate) const WIDTH: usize = 100;
/// The room after the widest name or email.
const NAME_GAP: usize = 2;
/// The status column's least width, and the room after its widest entry.
const STATUS_WIDTH: usize = 18;
const STATUS_GAP: usize = 2;
/// A longer email is cut, so one long address doesn't widen every row.
const EMAIL_CHARS: usize = 30;

/// Lays the snapshot out as lines, with a blank line above and below. Times are relative to the snapshot's
/// own time. `commands_not_found` are the apps whose command this client looked for and didn't find.
pub fn render(accounts: &Accounts, commands_not_found: &[App], style: Style, tz: &TimeZone) -> Vec<String> {
    let sections = sorted_sections(accounts);
    let ctx = Context {
        style,
        commands_not_found,
        now: Timestamp::from(accounts.as_of),
        tz,
        label_width: sections
            .iter()
            .flat_map(|(_, rows)| rows)
            .map(Row::label_width)
            .fold(LABEL_WIDTH, usize::max),
    };
    let rows: Vec<Vec<RowLines>> = sections
        .iter()
        .map(|(section, rows)| rows.iter().map(|row| ctx.row(section.kind, row)).collect())
        .collect();
    let widths = Widths::of(rows.iter().flatten());

    let mut lines = vec![String::new()];
    for (i, ((section, _), rows)) in sections.iter().zip(&rows).enumerate() {
        if i > 0 {
            lines.push(String::new());
        }
        lines.push(section.kind.heading().to_owned());
        lines.push(String::new());
        let notes = ctx.notes(section);
        let has_notes = !notes.is_empty();
        lines.extend(notes.into_iter().map(|note| format!("{INDENT}{note}")));
        if has_notes && !rows.is_empty() {
            lines.push(String::new());
        }
        for (j, row) in rows.iter().enumerate() {
            if j > 0 {
                lines.extend([String::new(), String::new()]);
            }
            lines.extend(row.render(&widths));
        }
    }
    lines.push(String::new());
    lines
}

struct Context<'a> {
    style: Style,
    /// The apps whose command this client didn't find, which are absent when they need it.
    commands_not_found: &'a [App],
    now: Timestamp,
    tz: &'a TimeZone,
    /// Every bar's label is padded to this width, so the bars line up across rows.
    label_width: usize,
}

impl Context<'_> {
    fn cell(&self) -> Cell {
        self.style.cell()
    }
}
