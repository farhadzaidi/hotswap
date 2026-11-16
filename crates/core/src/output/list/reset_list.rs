//! `reset list`: each account's banked resets, one row per kind, with the account's name and its plan on
//! its first row, in the list's sections and order. Accounts without resets are left out.

use std::iter;

use hotswap_protocol::accounts::{Accounts, KnownUsage, Usage};
use jiff::tz::TimeZone;

use super::resets::kind_rows;
use super::rows::{Row, sorted_sections};
use crate::output::checklist::{Report, Step, columns};
use crate::output::style::{Color, Style};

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
    let sections = sorted_sections(accounts);
    let named = |row: &&Row<'_>| name.is_none_or(|name| row.account.name == name);
    if name.is_some() && !sections.iter().flat_map(|(_, rows)| rows).any(|row| named(&row)) {
        let report = Report {
            headline: format!("No saved account is named {}", name.unwrap_or_default()),
            rows: Vec::new(),
            next: vec![Step::run("hotswap list")],
        };
        return Err(report.lines(style));
    }

    // One table for every section, so the columns line up across them.
    let mut table = Vec::new();
    let mut titles = Vec::new();
    for (section, rows) in &sections {
        let before = table.len();
        for (row, usage) in rows.iter().filter(named).filter_map(|row| Some((row, held(row)?))) {
            let Some(resets) = &usage.resets else {
                continue;
            };
            for (i, kind) in kind_rows(resets, style, tz).into_iter().enumerate() {
                let mut lead = style.cell();
                if i == 0 {
                    lead = lead.plain(&row.account.name);
                    if let Some(plan) = &usage.plan {
                        lead = lead.paint(&format!(" · {}", plan.name), Color::Dim);
                    }
                }
                table.push(iter::once(lead).chain(kind).collect::<Vec<_>>());
            }
        }
        if table.len() > before {
            titles.push((section.kind.title(), table.len() - before));
        }
    }
    if table.is_empty() {
        return Ok(vec![name.map_or_else(
            || String::from("No banked resets."),
            |name| format!("{name} has no banked resets."),
        )]);
    }
    let mut table = columns(&table).into_iter();
    let mut lines = Vec::new();
    for (title, count) in titles {
        lines.extend([String::new(), title.to_owned(), String::new()]);
        lines.extend(table.by_ref().take(count).map(|row| format!("  {row}")));
    }
    lines.push(String::new());
    Ok(lines)
}

/// The reading whose banked resets a row shows: the first app's, else the other Claude app's when only it
/// could read them. A signed-out account shows none, as in the list.
fn held<'a>(row: &Row<'a>) -> Option<&'a KnownUsage> {
    if row.account.signed_out.is_some() {
        return None;
    }
    let holds = |usage: &KnownUsage| usage.resets.as_ref().is_some_and(|resets| !resets.kinds.is_empty());
    match &row.account.usage {
        Usage::Known(usage) if holds(usage) => Some(usage),
        _ => row.other.map(|(_, usage)| usage).filter(|usage| holds(usage)),
    }
}
