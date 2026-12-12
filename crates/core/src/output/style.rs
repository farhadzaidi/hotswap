//! Color on a terminal: whether lines carry it, the fixed palette, and text that knows its width on screen.

use std::fmt::Write;

/// Whether the lines carry colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Plain,
    Color,
}

impl Style {
    /// Colors only on a terminal, and only when `NO_COLOR` is unset.
    pub fn new(is_terminal: bool, no_color: bool) -> Self {
        if is_terminal && !no_color {
            Style::Color
        } else {
            Style::Plain
        }
    }

    /// Empty text in this style, to build on.
    pub(crate) fn cell(self) -> Cell {
        Cell {
            text: String::new(),
            width: 0,
            style: self,
        }
    }

    /// `text` in `color`, or as it is without colors.
    pub(crate) fn paint(self, text: &str, color: Color) -> String {
        self.cell().paint(text, color).text
    }
}

/// How many columns a line takes on screen: its characters, without the color codes in it.
pub(crate) fn visible_width(line: &str) -> usize {
    let mut width = 0;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            chars.by_ref().find(|&c| c == 'm');
        } else {
            width += 1;
        }
    }
    width
}

/// Text with its width on screen, which color codes don't add to.
#[derive(Clone)]
pub(crate) struct Cell {
    pub(crate) text: String,
    pub(crate) width: usize,
    style: Style,
}

impl Cell {
    pub(crate) fn plain(mut self, text: &str) -> Self {
        self.text.push_str(text);
        self.width += text.chars().count();
        self
    }

    pub(crate) fn paint(mut self, text: &str, color: Color) -> Self {
        if self.style == Style::Plain || text.is_empty() {
            return self.plain(text);
        }
        // Writing to a `String` can't fail.
        let _ = write!(self.text, "\x1b[38;5;{}m{text}\x1b[0m", color as u8);
        self.width += text.chars().count();
        self
    }

    pub(crate) fn padded(&self, width: usize) -> String {
        format!("{}{}", self.text, " ".repeat(width.saturating_sub(self.width)))
    }
}

/// Entries of the 256-color palette, which a terminal theme can't remap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Color {
    Green = 77,
    Yellow = 221,
    Red = 203,
    Dim = 245,
    /// Dimmer than `Dim`, for resets that can't be used now.
    Faint = 240,
    Track = 238,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_show_only_on_a_terminal_without_no_color() {
        assert_eq!(Style::new(true, false), Style::Color);
        assert_eq!(Style::new(true, true), Style::Plain);
        assert_eq!(Style::new(false, false), Style::Plain);
    }

    #[test]
    fn color_codes_add_nothing_to_a_cells_width() {
        let cell = Style::Color.cell().plain("ab").paint("cd", Color::Red);
        assert_eq!(cell.text, "ab\x1b[38;5;203mcd\x1b[0m");
        assert_eq!(cell.padded(6), "ab\x1b[38;5;203mcd\x1b[0m  ");
        assert_eq!(visible_width(&cell.padded(6)), 6);
    }
}
