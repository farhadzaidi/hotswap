//! `reset list`: each account's banked resets, one line per kind, with the account's name and its plan on its
//! first line, in the list's sections and order. Each section opens with a legend of what each kind in it
//! clears and lines up its own columns. Accounts without resets are left out.

use hotswap_protocol::accounts::{Accounts, KnownUsage, Usage};
use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::resets::{Held, Holder, ResetTable, wrap_parts};
use super::rows::{Row, sorted_sections};
use super::{INDENT, WIDTH};
use crate::output::checklist::{Report, Step};
use crate::output::messages::{no_such_account, sentence};
use crate::output::style::{Color, Style};

/// The room between a section's title and its legend.
const TITLE_GAP: &str = "   ";

/// The resets of every account, or of the account named `name`, as lines. A name that no app has saved is
/// an error, as the report that says so.
///
/// # Errors
///
/// Returns the report's lines when no app has an account named `name`.
pub fn render_resets(
    accounts: &Accounts,
    name: Option<&str>,
    style: Style,
    tz: &TimeZone,
) -> Result<Vec<String>, Vec<String>> {
    let now = Timestamp::from(accounts.as_of);
    let sections = sorted_sections(accounts);
    let named = |row: &&Row<'_>| name.is_none_or(|name| row.account.name == name);
    if name.is_some() && !sections.iter().flat_map(|(_, rows)| rows).any(|row| named(&row)) {
        let report = Report {
            headline: sentence(&no_such_account(name.unwrap_or_default())),
            details: Vec::new(),
            next: vec![Step::run("hotswap list")],
        };
        return Err(report.lines(style));
    }

    let mut lines = Vec::new();
    for (section, rows) in &sections {
        let holders: Vec<Holder<'_>> = rows
            .iter()
            .filter(named)
            .filter_map(|row| {
                let (usage, resets) = held(row)?;
                let mut lead = style.cell().plain(&row.account.name);
                if let Some(plan) = usage.plan.as_ref().and_then(|plan| plan.name.as_deref()) {
                    lead = lead.paint(&format!(" · {plan}"), Color::Dim);
                }
                Some(Holder {
                    lead: Some(lead),
                    resets,
                })
            })
            .collect();
        if holders.is_empty() {
            continue;
        }
        let table = ResetTable::of(&holders, WIDTH - INDENT.len(), style, now, tz);
        let title = section.kind.title();
        let head = format!("{title}{TITLE_GAP}");
        let legend = wrap_parts(table.legend.iter().map(String::as_str), WIDTH - head.len());
        lines.push(String::new());
        // Resets known only by their count say nothing for a legend.
        if legend.is_empty() {
            lines.push(title.to_owned());
        }
        for (i, part) in legend.iter().enumerate() {
            let lead = if i == 0 { head.clone() } else { " ".repeat(head.len()) };
            lines.push(format!("{lead}{}", style.paint(part, Color::Dim)));
        }
        lines.push(String::new());
        lines.extend(table.lines.iter().map(|line| format!("{INDENT}{line}")));
    }
    if lines.is_empty() {
        return Ok(vec![name.map_or_else(
            || String::from("No banked resets."),
            |name| format!("{name} has no banked resets."),
        )]);
    }
    lines.push(String::new());
    Ok(lines)
}

/// The reading whose banked resets a row shows, and its resets: the first app's, else the other Claude app's
/// when only it could read them. Resets known only by their count show as that. A signed-out account shows
/// none, as in the list.
fn held<'a>(row: &Row<'a>) -> Option<(&'a KnownUsage, Held<'a>)> {
    if row.account.signed_out.is_some() {
        return None;
    }
    let holds = |usage: &'a KnownUsage| match (&usage.resets, usage.unlisted_resets) {
        (Some(resets), _) if !resets.kinds.is_empty() => Some((usage, Held::Listed(resets))),
        (None, Some(count)) if count > 0 => Some((usage, Held::Counted(count))),
        _ => None,
    };
    let first = match &row.account.usage {
        Usage::Known(usage) => holds(usage),
        _ => None,
    };
    first.or_else(|| row.other.and_then(|(_, usage)| holds(usage)))
}
