//! One row laid out in columns: the marks, the name and email, the status, and the bars, then the resets
//! line, beside the Fable bar when it fits there.

use hotswap_protocol::accounts::{AccountEntry, ActiveAccount, KnownUsage, Status};
use jiff::Timestamp;

use super::bars::{label, short_usage, status_color};
use super::resets::wrap_parts;
use super::rows::{Reading, Row, Section, SectionKind, login_expired, mark, short_label};
use super::{Cell, Color, Context, EMAIL_CHARS, INDENT, NAME_GAP, STATUS_GAP, STATUS_WIDTH, Style, WIDTH};
use crate::login::EXPIRY_WARNING;
use crate::output::{absence, messages};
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
        let shared = section.kind == SectionKind::Claude;
        let mut lines = Vec::new();
        for &(app, entry) in &section.entries {
            let scope = if shared {
                format!("{}: ", short_label(app))
            } else {
                String::new()
            };
            let warning = |text: &str| self.note(&format!("! {scope}"), text, Color::Yellow);
            let quiet = |text: &str| self.note(&scope, text, Color::Dim);
            let command_found = !self.commands_not_found.contains(&app);
            // The line names the app itself, so it needs no scope.
            if let Some(absence) = absence(app, entry.setup_problem.as_ref(), command_found) {
                lines.extend(self.note("! ", &absence.line(app), Color::Yellow));
                continue;
            }
            if let Some(problem) = &entry.setup_problem {
                lines.extend(warning(&problem.message));
                continue;
            }
            if entry.active == ActiveAccount::None {
                lines.extend(warning("not logged in"));
            }
            if entry.chat_signed_out {
                lines.extend(warning("chat is signed out"));
            }
            if entry.accounts.is_empty() {
                lines.extend(quiet("no saved accounts"));
            }
            // An expired login is signed out too, but says the more telling of the two.
            let (expired, signed_out): (Vec<&AccountEntry>, Vec<&AccountEntry>) = entry
                .accounts
                .iter()
                .filter(|account| account.signed_out.is_some() || login_expired(account, self.now))
                .partition(|account| login_expired(account, self.now));
            for (state, accounts) in [("login expired", expired), ("signed out", signed_out)] {
                if accounts.is_empty() {
                    continue;
                }
                let names: Vec<&str> = accounts.iter().map(|account| account.name.as_str()).collect();
                lines.extend(warning(&format!(
                    "{state}: {} · {}",
                    names.join(", "),
                    messages::sign_in_again(app)
                )));
            }
            // Running Claude Code sessions pick up a switch only within the settle time.
            if let Some(until) = entry.settling_until
                && let Some(switch) = &entry.last_switch
            {
                let seconds = self.now.duration_since(switch.at.into()).as_secs().max(0);
                let settle = Timestamp::from(until).duration_since(switch.at.into()).as_secs().max(0);
                lines.extend(quiet(&format!(
                    "switched to {} {seconds}s ago · sessions catch up within {settle}s",
                    switch.to.name
                )));
            }
        }
        lines
    }

    /// A note in `color`, after `head`. One that would pass the list's width goes on at its next ` · ` part,
    /// on a line of its own under the first part.
    fn note(&self, head: &str, text: &str, color: Color) -> Vec<String> {
        let indent = " ".repeat(head.chars().count());
        let room = WIDTH - INDENT.len() - indent.len();
        wrap_parts(text.split(" · "), room)
            .iter()
            .enumerate()
            .map(|(i, part)| {
                let lead = if i == 0 { head } else { indent.as_str() };
                self.cell().paint(&format!("{lead}{part}"), color).text
            })
            .collect()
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
        let status_word = match word {
            Some(word) => self.cell().paint(label(word), status_color(word)),
            None => self.cell(),
        };
        let mut status = vec![status_word];
        let expires_at = row.account.expires_at.map(Timestamp::from);
        if !row.expired_on.is_empty() {
            let expired = if row.expired_on.len() == row.saved_on.len() {
                String::from("login expired")
            } else {
                let apps: Vec<&str> = row.expired_on.iter().map(|&app| short_label(app)).collect();
                format!("login expired ({})", apps.join("/"))
            };
            status.push(self.cell().paint(&expired, Color::Red));
        } else if let Some(at) = expires_at.filter(|&at| at <= shift(self.now, EXPIRY_WARNING)) {
            let warning = format!("! expires {}", format_date(at, self.tz));
            status.push(self.cell().paint(&warning, Color::Yellow));
        }

        // A reading that stands in shows as any other: the daemon stops sending it once it is too old. An
        // expired login says so in the status column, so its mark adds nothing here.
        let first_expired = row.saved_on.first().is_some_and(|app| row.expired_on.contains(app));
        let mut bars = match reading {
            Reading::Usage(usage, _) => self.bars(usage),
            Reading::Unknown(_) => Vec::new(),
            Reading::SignedOut(_) if first_expired => Vec::new(),
            Reading::SignedOut(message) => vec![self.cell().paint(message, Color::Red)],
        };
        let window_bars = if word.is_some() { bars.len() } else { 0 };
        if bars.is_empty() && !first_expired {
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
            Reading::Usage(
                KnownUsage {
                    resets: None,
                    unlisted_resets: Some(count),
                    ..
                },
                _,
            ) if *count > 0 => Some(self.unlisted_line(*count)),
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
