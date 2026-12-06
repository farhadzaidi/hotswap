//! One row laid out in columns: the marks, the name and email, the status, and the bars, then the resets
//! line, beside the Fable bar when it fits there.

use hotswap_protocol::accounts::{ActiveAccount, KnownUsage, Status};
use jiff::Timestamp;

use super::bars::{label, short_usage, status_color};
use super::rows::{Reading, Row, Section, SectionKind, mark, short_label};
use super::{Cell, Color, Context, EMAIL_CHARS, INDENT, NAME_GAP, STATUS_GAP, STATUS_WIDTH, Style};
use crate::login::EXPIRY_WARNING;
use crate::output::{absence, reserve_mark};
use crate::time::{format_date, shift};

/// The line of a row the resets line may share with the Fable bar: the third, under the name and the email.
const BESIDE_FABLE: usize = 2;
/// The room the resets line leaves before the bar beside it.
const RESETS_GAP: usize = 2;

/// A row's lines: those with columns, then the resets line.
pub(super) struct RowLines {
    marks: Cell,
    /// The name column's lines: the name, then the email.
    left: Vec<Cell>,
    /// The status column's lines: the status, then the expiry warning.
    status: Vec<Cell>,
    /// The bar column's lines: the window bars, then another app's differing reading.
    bars: Vec<Cell>,
    /// How many of `bars` are window bars, Fable's included.
    window_bars: usize,
    /// The banked resets, when the account holds any.
    resets: Option<Cell>,
}

/// The columns' widths, shared by every row of every section.
pub(super) struct Widths {
    marks: usize,
    name: usize,
    status: usize,
}

impl Widths {
    pub(super) fn of<'a>(rows: impl Iterator<Item = &'a RowLines>) -> Self {
        let mut widths = Widths {
            marks: 1,
            name: 0,
            status: 0,
        };
        for row in rows {
            widths.marks = widths.marks.max(row.marks.width);
            widths.name = widths
                .name
                .max(row.left.iter().map(|cell| cell.width).max().unwrap_or(0));
            widths.status = widths
                .status
                .max(row.status.iter().map(|cell| cell.width).max().unwrap_or(0));
        }
        widths.name += NAME_GAP;
        widths.status = STATUS_WIDTH.max(widths.status + STATUS_GAP);
        widths
    }

    /// Where the name column starts, which the resets line starts at too.
    fn indent(&self) -> String {
        format!("{INDENT}{} ", " ".repeat(self.marks))
    }
}

impl RowLines {
    pub(super) fn render(&self, widths: &Widths) -> Vec<String> {
        // With a Fable bar on the third line, the name and status columns are free there.
        let beside_fable = self.resets.as_ref().is_some_and(|resets| {
            self.window_bars > BESIDE_FABLE && resets.width + RESETS_GAP <= widths.name + widths.status
        });
        let count = self.left.len().max(self.status.len()).max(self.bars.len());
        let empty = Style::Plain.cell();
        let mut lines = Vec::new();
        for i in 0..count {
            let marks = if i == 0 { &self.marks } else { &empty };
            let columns = match &self.resets {
                Some(resets) if beside_fable && i == BESIDE_FABLE => resets.padded(widths.name + widths.status),
                _ => format!(
                    "{}{}",
                    self.left.get(i).unwrap_or(&empty).padded(widths.name),
                    self.status.get(i).unwrap_or(&empty).padded(widths.status)
                ),
            };
            let line = format!(
                "{INDENT}{} {columns}{}",
                marks.padded(widths.marks),
                self.bars.get(i).map_or("", |cell| cell.text.as_str()),
            );
            let line = line.trim_end();
            if !line.is_empty() {
                lines.push(line.to_owned());
            }
        }
        if let Some(resets) = self.resets.as_ref().filter(|_| !beside_fable) {
            lines.push(format!("{}{}", widths.indent(), resets.text));
        }
        lines
    }
}

impl Context<'_> {
    /// The notes above a section's rows, app by app. An absent app, or one with a setup problem, shows only
    /// that: the other notes would only follow from it, such as "not logged in" for an app that isn't
    /// installed.
    pub(super) fn notes(&self, section: &Section<'_>) -> Vec<String> {
        let shared = section.entries.len() > 1;
        let mut lines = Vec::new();
        for &(app, entry) in &section.entries {
            let scope = if shared {
                format!("{}: ", short_label(app))
            } else {
                String::new()
            };
            let warning = |text: &str| self.cell().paint(&format!("! {scope}{text}"), Color::Yellow).text;
            let quiet = |text: &str| self.cell().paint(&format!("{scope}{text}"), Color::Dim).text;
            let command_found = !self.commands_not_found.contains(&app);
            // The line names the app itself, so it needs no scope.
            if let Some(absence) = absence(app, entry.setup_problem.as_ref(), command_found) {
                lines.push(
                    self.cell()
                        .paint(&format!("! {}", absence.line(app)), Color::Yellow)
                        .text,
                );
                continue;
            }
            if let Some(problem) = &entry.setup_problem {
                lines.push(warning(&problem.message));
                continue;
            }
            if entry.active == ActiveAccount::None {
                lines.push(warning("not logged in"));
            }
            if entry.chat_signed_out {
                lines.push(warning("chat is signed out"));
            }
            if entry.accounts.is_empty() {
                lines.push(quiet("no saved accounts"));
            }
            // Running Claude Code sessions pick up a switch only within the settle time.
            if entry.settling_until.is_some()
                && let Some(switch) = &entry.last_switch
            {
                let seconds = self.now.duration_since(switch.at.into()).as_secs().max(0);
                lines.push(quiet(&format!(
                    "switched to {} {seconds}s ago · sessions catch up within 30s",
                    switch.to.name
                )));
            }
        }
        lines
    }

    pub(super) fn row(&self, kind: SectionKind, row: &Row<'_>) -> RowLines {
        let marks = row
            .in_use
            .iter()
            .fold(self.cell(), |marks, &app| marks.plain(mark(app)));

        let mut name = self.cell().plain(&row.account.name);
        if kind == SectionKind::Claude {
            let apps: Vec<&str> = row.saved_on.iter().map(|&app| short_label(app)).collect();
            name = name.paint(&format!(" ({})", apps.join("/")), Color::Dim);
        }
        let mut left = vec![name];
        if let Some(email) = &row.account.email {
            left.push(self.cell().paint(&shown_email(email), Color::Dim));
        }

        let reading = row.reading();
        let word = match reading {
            Reading::Usage(_, word) => Some(word),
            Reading::Unknown(_) | Reading::SignedOut(_) => None,
        };
        let mut status = self.cell();
        if let Some(word) = word {
            status = status.paint(label(word), status_color(word));
        }
        if row.account.reserve {
            status = status.paint(reserve_mark(word.is_some()), Color::Dim);
        }
        let mut status = vec![status];
        let expires_at = row.account.expires_at.map(Timestamp::from);
        if let Some(at) = expires_at.filter(|&at| at <= shift(self.now, EXPIRY_WARNING)) {
            let warning = format!("! expires {}", format_date(at, self.tz));
            status.push(self.cell().paint(&warning, Color::Yellow));
        }

        // A reading that stands in shows as any other: the daemon stops sending it once it is too old.
        let mut bars = match reading {
            Reading::Usage(usage, _) => self.bars(usage),
            Reading::Unknown(_) => Vec::new(),
            Reading::SignedOut(message) => vec![self.cell().paint(message, Color::Red)],
        };
        let window_bars = if word.is_some() { bars.len() } else { 0 };
        if bars.is_empty() {
            let rate_limited_until = match reading {
                Reading::Unknown(until) => until,
                Reading::Usage(..) | Reading::SignedOut(_) => None,
            };
            bars.push(self.cell().paint(&self.unknown(rate_limited_until), Color::Dim));
        }
        if let Some((app, other)) = row.other
            && other.status != Status::Other
            && word != Some(other.status)
        {
            bars.push(
                self.cell()
                    .paint(&format!("{}: ", short_label(app)), Color::Dim)
                    .paint(label(other.status), status_color(other.status))
                    .paint(&format!(" ({})", short_usage(other)), Color::Dim),
            );
        }

        let resets = match reading {
            Reading::Usage(
                KnownUsage {
                    resets: Some(resets), ..
                },
                _,
            ) if resets.count > 0 => Some(self.resets_line(resets)),
            _ => None,
        };

        RowLines {
            marks,
            left,
            status,
            bars,
            window_bars,
            resets,
        }
    }
}

/// The email as the list shows it: cut short, so one long address doesn't widen every row.
fn shown_email(email: &str) -> String {
    if email.chars().count() <= EMAIL_CHARS {
        return email.to_owned();
    }
    let mut cut: String = email.chars().take(EMAIL_CHARS - 1).collect();
    cut.push('…');
    cut
}
