//! A reading drawn as bars: one per window, then Fable's allowance, and the words for usage that is
//! unknown.

use hotswap_protocol::accounts::{KnownUsage, Period, Status};
use hotswap_protocol::time::Time;
use jiff::Timestamp;

use super::{BAR_CELLS, Cell, Color, Context, FABLE_LABEL};
use crate::time::format_time;
use crate::usage::{LOW_PERCENT, whole_percent};

impl Context<'_> {
    /// A reading's bars: a bar per window this build knows, then Fable's.
    pub(super) fn bars(&self, usage: &KnownUsage) -> Vec<Cell> {
        let windows = usage.windows.iter().filter_map(|window| {
            let (label, span) = period_labels(window.period)?;
            Some(self.bar(label, span, window.used_percent, window.resets_at, window.out))
        });
        let fable = usage
            .fable
            .as_ref()
            .map(|fable| self.bar(FABLE_LABEL, "7d", fable.used_percent, fable.resets_at, fable.out));
        windows.chain(fable).collect()
    }

    /// One bar, such as `5h  ██████░░░░░░   51%  resets 3:30 PM`, its label padded to the list's label
    /// width and a space. `span` is how long a window that hasn't started lasts.
    fn bar(&self, label: &str, span: &str, used: f64, resets_at: Option<Time>, out: bool) -> Cell {
        let color = if out {
            Color::Red
        } else if used >= LOW_PERCENT {
            Color::Yellow
        } else {
            Color::Green
        };
        let (filled, track): (Vec<u32>, Vec<u32>) =
            (1..=BAR_CELLS).partition(|&cell| used * f64::from(BAR_CELLS) >= f64::from(cell * 100));
        let reset = match resets_at.map(Timestamp::from) {
            Some(at) if out => format!("back {}", format_time(at, self.now, self.tz)),
            Some(at) => format!("resets {}", format_time(at, self.now, self.tz)),
            None => format!("resets {span} after first use"),
        };
        self.cell()
            .plain(&format!("{label:<0$} ", self.label_width))
            .paint(&"█".repeat(filled.len()), color)
            .paint(&"░".repeat(track.len()), Color::Track)
            .plain("  ")
            .paint(&format!("{:>4}", whole_percent(used)), color)
            .plain("  ")
            .paint(&reset, Color::Dim)
    }

    /// `usage unknown`, with until when the service asked hotswap not to call.
    pub(super) fn unknown(&self, rate_limited_until: Option<Time>) -> String {
        match rate_limited_until {
            Some(until) => format!("usage unknown ({})", self.rate_limited(until)),
            None => String::from("usage unknown"),
        }
    }

    fn rate_limited(&self, until: Time) -> String {
        format!(
            "usage checks rate-limited until {}",
            format_time(until.into(), self.now, self.tz)
        )
    }
}

/// A window's bar label and the span its reset text names.
pub(super) fn period_labels(period: Period) -> Option<(&'static str, &'static str)> {
    match period {
        Period::FiveHour => Some(("5h", "5h")),
        Period::Weekly => Some(("wk", "7d")),
        Period::Other => None,
    }
}

/// Usage in short form, such as `5h 18%, 7d 40%`.
pub(crate) fn short_usage(usage: &KnownUsage) -> String {
    let windows: Vec<String> = usage
        .windows
        .iter()
        .filter_map(|window| {
            let (_, span) = period_labels(window.period)?;
            Some(format!("{span} {}", whole_percent(window.used_percent)))
        })
        .collect();
    windows.join(", ")
}

/// The status word in the list and in messages.
pub(super) fn label(status: Status) -> &'static str {
    match status {
        Status::Ready => "READY",
        Status::Low => "LOW",
        Status::Out => "OUT",
        Status::Other => "?",
    }
}

pub(super) fn status_color(status: Status) -> Color {
    match status {
        Status::Ready | Status::Other => Color::Green,
        Status::Low => Color::Yellow,
        Status::Out => Color::Red,
    }
}
