//! Showing a moved session again in its terminal: the key a terminal goes by, and how long a queued
//! attach lives.

use std::fmt;

use jiff::SignedDuration;

/// How long a queued attach waits for its terminal to claim it. A shell draws its prompt the moment the
/// session's process exits, which is at most about 20 seconds after the move began; a longer wait would
/// let a terminal that later reuses the tty claim it.
pub const ATTACH_LIFE: SignedDuration = SignedDuration::from_mins(2);

/// The folder in hotswap's state folder that holds a file per queued attach, named by its terminal key.
pub const ATTACH_FOLDER: &str = "attach";

/// hotswap's own command name. On Windows a terminal's key skips it: `hotswap remote attach` runs `claude
/// attach` as its child, so the shell is that hotswap's parent.
pub const HOTSWAP: &str = "hotswap";

/// What a terminal goes by: its tty without `/dev/`, each `/` as `_` (`ttys004`, `pts_3`), or on Windows,
/// which has no tty, `pid-<pid>` of the shell that started the process.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TerminalKey(String);

impl TerminalKey {
    /// The key of the terminal a process runs in, from its tty, or on Windows its parent's pid. A process
    /// with neither, such as one without a terminal, has none.
    pub fn of(tty: Option<&str>, parent: Option<u32>, windows: bool) -> Option<Self> {
        if windows {
            return parent.map(|pid| Self(format!("pid-{pid}")));
        }
        let tty = tty?;
        let name = tty.strip_prefix("/dev/").unwrap_or(tty);
        Self::parse(&name.replace('/', "_"))
    }

    /// A key as a client sends it. It must be a plain file name, since it names one.
    pub fn parse(key: &str) -> Option<Self> {
        let plain = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c);
        (!key.is_empty() && key != "." && key != ".." && key.chars().all(plain)).then(|| Self(key.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TerminalKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_goes_by_its_tty_or_on_windows_by_its_shell() {
        let key = |tty, parent, windows| TerminalKey::of(tty, parent, windows).map(|key| key.to_string());
        assert_eq!(key(Some("/dev/ttys004"), Some(7), false).as_deref(), Some("ttys004"));
        assert_eq!(key(Some("/dev/pts/3"), None, false).as_deref(), Some("pts_3"));
        assert_eq!(key(None, Some(7), false), None);
        assert_eq!(key(None, Some(4120), true).as_deref(), Some("pid-4120"));
        assert_eq!(key(None, None, true), None);
    }

    #[test]
    fn a_key_from_a_client_must_be_a_plain_file_name() {
        assert!(TerminalKey::parse("ttys004").is_some());
        assert!(TerminalKey::parse("pid-12").is_some());
        for bad in ["", ".", "..", "../x", "a/b", "a b", "a\\b"] {
            assert_eq!(TerminalKey::parse(bad), None, "{bad:?}");
        }
    }
}
