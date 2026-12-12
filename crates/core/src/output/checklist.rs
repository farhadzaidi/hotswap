//! Marked lines, as `doctor` and `reset` print them (`✓`, `!`, `✗`), rows lined up in columns, and the report
//! a refused or failed command prints: a `✗` headline, rows under it, and what to do next.

use crate::output::style::{Cell, Color, Style};

/// The space between two columns.
pub(crate) const COLUMN_GAP: &str = "   ";

/// A report's details start this far in, past the headline's mark.
pub(crate) const DETAIL_INDENT: &str = "      ";

/// How a line came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    Pass,
    Warn,
    Fail,
}

impl Mark {
    fn symbol(self) -> &'static str {
        match self {
            Mark::Pass => "✓",
            Mark::Warn => "!",
            Mark::Fail => "✗",
        }
    }

    fn color(self) -> Color {
        match self {
            Mark::Pass => Color::Green,
            Mark::Warn => Color::Yellow,
            Mark::Fail => Color::Red,
        }
    }
}

/// One marked line, indented: `  ✓ text`. A warning's or a failure's text takes the mark's color too.
pub(crate) fn line(mark: Mark, text: &str, style: Style) -> String {
    let text = if mark == Mark::Pass {
        text.to_owned()
    } else {
        style.paint(text, mark.color())
    };
    format!("  {} {text}", style.paint(mark.symbol(), mark.color()))
}

/// Rows of cells as lines, each column as wide as its widest cell and the next one three spaces on. A column
/// empty in every row takes no room, and empty columns at a row's end leave no spaces.
pub(crate) fn columns(rows: &[Vec<Cell>]) -> Vec<String> {
    let count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..count)
        .map(|at| {
            rows.iter()
                .filter_map(|row| row.get(at))
                .map(|cell| cell.width)
                .max()
                .unwrap_or(0)
        })
        .collect();
    rows.iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .zip(&widths)
                .filter(|&(_, &width)| width > 0)
                .map(|(cell, &width)| cell.padded(width))
                .collect();
            cells.join(COLUMN_GAP).trim_end().to_owned()
        })
        .collect()
}

/// A step to take next: something to do, or a command to run, which is shown dimmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Do(String),
    Run(String),
}

impl Step {
    pub(crate) fn act(text: impl Into<String>) -> Self {
        Self::Do(text.into())
    }

    pub(crate) fn run(command: impl Into<String>) -> Self {
        Self::Run(command.into())
    }
}

/// `    Next:  <step>`, then each further step aligned under the first.
fn next_lines(steps: &[Step], style: Style) -> Vec<String> {
    steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            let lead = if i == 0 { "Next:  " } else { "       " };
            let step = match step {
                Step::Do(text) => text.clone(),
                Step::Run(command) => style.paint(command, Color::Dim),
            };
            format!("    {lead}{step}")
        })
        .collect()
}

/// Why a command did nothing, and what to do: the headline, rows under it, and the next steps.
#[derive(Default)]
pub(crate) struct Report {
    pub(crate) headline: String,
    /// Lines that say more, laid out already, such as the account's resets.
    pub(crate) details: Vec<String>,
    pub(crate) next: Vec<Step>,
}

impl Report {
    /// The report's lines: `  ✗ <headline>`, then its rows and its `Next:` steps, each after a blank line.
    pub(crate) fn lines(&self, style: Style) -> Vec<String> {
        self.marked(Mark::Fail, style)
    }

    /// The report's lines under another mark, such as a warning that names what to do next.
    pub(crate) fn marked(&self, mark: Mark, style: Style) -> Vec<String> {
        let mut lines = vec![line(mark, &self.headline, style)];
        if !self.details.is_empty() {
            lines.push(String::new());
            lines.extend(self.details.iter().map(|detail| format!("{DETAIL_INDENT}{detail}")));
        }
        if !self.next.is_empty() {
            lines.push(String::new());
            lines.extend(next_lines(&self.next, style));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(row: &[&str]) -> Vec<Cell> {
        row.iter().map(|&cell| Style::Plain.cell().plain(cell)).collect()
    }

    #[test]
    fn marked_lines_are_indented_and_only_problems_take_the_marks_color() {
        assert_eq!(line(Mark::Pass, "fine", Style::Plain), "  ✓ fine");
        assert_eq!(line(Mark::Warn, "hm", Style::Plain), "  ! hm");
        assert_eq!(
            line(Mark::Fail, "no", Style::Color),
            "  \x1b[38;5;203m✗\x1b[0m \x1b[38;5;203mno\x1b[0m"
        );
        assert_eq!(line(Mark::Pass, "ok", Style::Color), "  \x1b[38;5;77m✓\x1b[0m ok");
    }

    #[test]
    fn columns_line_up_three_spaces_apart_without_trailing_spaces() {
        assert_eq!(
            columns(&[cells(&["full", "×1", "usable now"]), cells(&["Fable", "×12", ""])]),
            ["full    ×1    usable now", "Fable   ×12"]
        );
        assert_eq!(
            columns(&[cells(&["full", "", "usable now"]), cells(&["Fable", "", "cooldown"])]),
            ["full    usable now", "Fable   cooldown"]
        );
        let dimmed = vec![
            Style::Color.cell().paint("ab", Color::Dim),
            Style::Color.cell().plain("c"),
        ];
        assert_eq!(
            columns(&[dimmed, cells(&["abcd", "e"])])[0],
            "\x1b[38;5;245mab\x1b[0m     c"
        );
    }

    #[test]
    fn a_report_has_a_failed_headline_details_and_next_steps_with_commands_dimmed() {
        let report = Report {
            headline: "work has no full reset".into(),
            details: columns(&[cells(&["Fable", "×3", "usable now"])]),
            next: vec![
                Step::run("hotswap reset work fable"),
                Step::act("try again in a minute"),
            ],
        };
        assert_eq!(
            report.lines(Style::Plain),
            [
                "  ✗ work has no full reset",
                "",
                "      Fable   ×3   usable now",
                "",
                "    Next:  hotswap reset work fable",
                "           try again in a minute",
            ]
        );
        let colored = report.lines(Style::Color);
        assert_eq!(colored[4], "    Next:  \x1b[38;5;245mhotswap reset work fable\x1b[0m");
        assert!(!colored.iter().any(|line| line.contains('`')));
    }

    #[test]
    fn a_report_without_rows_or_steps_is_its_headline() {
        let report = Report {
            headline: "work has no banked resets".into(),
            ..Report::default()
        };
        assert_eq!(report.lines(Style::Plain), ["  ✗ work has no banked resets"]);
    }
}
