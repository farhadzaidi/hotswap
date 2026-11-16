//! Showing a moved session again in its terminal: the key a terminal goes by, how long a queued attach
//! lives, and the shell hook that claims it at the next prompt.

use std::fmt;
use std::path::Path;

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

/// The variable the shell hook sets to its shell's name.
pub const HOOK_VARIABLE: &str = "HOTSWAP_SHELL_HOOK";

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

    /// A key as the shell hook sends it. It must be a plain file name, since it names one.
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

/// A shell the hook is written for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Zsh,
    Bash,
    Fish,
    Pwsh,
}

impl Shell {
    pub const ALL: [Self; 4] = [Self::Zsh, Self::Bash, Self::Fish, Self::Pwsh];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Zsh => "zsh",
            Self::Bash => "bash",
            Self::Fish => "fish",
            Self::Pwsh => "pwsh",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|shell| shell.as_str() == name)
    }

    /// The shell a `SHELL` path names, such as `/bin/zsh`.
    pub fn from_path(path: &str) -> Option<Self> {
        let name = path.rsplit(['/', '\\']).next()?;
        Self::parse(name.strip_suffix(".exe").unwrap_or(name))
    }

    /// The line that loads the hook, for the shell's startup file, and that file.
    pub fn startup_line(self) -> (&'static str, &'static str) {
        match self {
            Self::Zsh => (r#"eval "$(hotswap init zsh)""#, "~/.zshrc"),
            Self::Bash => (r#"eval "$(hotswap init bash)""#, "~/.bashrc"),
            Self::Fish => ("hotswap init fish | source", "~/.config/fish/config.fish"),
            Self::Pwsh => ("hotswap init pwsh | Out-String | Invoke-Expression", "$PROFILE"),
        }
    }

    /// The hook: at each prompt, when the daemon queued an attach for this terminal, it runs `program remote
    /// attach --queued <key>`. It works out its key once, and checks for the file with the shell's own test,
    /// so a prompt costs no process.
    pub fn hook(self, program: &Path, folder: &Path) -> String {
        match self {
            Self::Zsh => format!(
                "# hotswap: show a session hotswap moved again in this terminal (hotswap remote).\n\
                 if [[ -o interactive && -n $TTY ]]; then\n\
                 \x20 typeset -g _hotswap_key=${{TTY#/dev/}}\n\
                 \x20 _hotswap_key=${{_hotswap_key//\\//_}}\n\
                 \x20 _hotswap_attach() {{\n\
                 \x20   [[ -e {folder}/$_hotswap_key ]] && {program} remote attach --queued \"$_hotswap_key\"\n\
                 \x20   return 0\n\
                 \x20 }}\n\
                 \x20 typeset -ga precmd_functions\n\
                 \x20 (( ${{precmd_functions[(Ie)_hotswap_attach]}} )) || precmd_functions+=(_hotswap_attach)\n\
                 \x20 export {HOOK_VARIABLE}=zsh\n\
                 fi\n",
                folder = posix_quote(folder),
                program = posix_quote(program),
            ),
            Self::Bash => format!(
                "# hotswap: show a session hotswap moved again in this terminal (hotswap remote).\n\
                 if [[ $- == *i* ]] && _hotswap_key=$(tty 2>/dev/null); then\n\
                 \x20 _hotswap_key=${{_hotswap_key#/dev/}}\n\
                 \x20 _hotswap_key=${{_hotswap_key//\\//_}}\n\
                 \x20 _hotswap_attach() {{\n\
                 \x20   [[ -e {folder}/$_hotswap_key ]] && {program} remote attach --queued \"$_hotswap_key\"\n\
                 \x20   return 0\n\
                 \x20 }}\n\
                 \x20 case \";${{PROMPT_COMMAND:-}};\" in\n\
                 \x20   *\";_hotswap_attach;\"*) ;;\n\
                 \x20   *) PROMPT_COMMAND=\"_hotswap_attach${{PROMPT_COMMAND:+;$PROMPT_COMMAND}}\" ;;\n\
                 \x20 esac\n\
                 \x20 export {HOOK_VARIABLE}=bash\n\
                 fi\n",
                folder = posix_quote(folder),
                program = posix_quote(program),
            ),
            Self::Fish => format!(
                "# hotswap: show a session hotswap moved again in this terminal (hotswap remote).\n\
                 if status is-interactive; and set -l _hotswap_tty (tty 2>/dev/null)\n\
                 \x20   set -g _hotswap_key (string replace -a / _ (string replace -r '^/dev/' '' -- $_hotswap_tty))\n\
                 \x20   function _hotswap_attach --on-event fish_prompt\n\
                 \x20       test -e {folder}/$_hotswap_key; and {program} remote attach --queued $_hotswap_key\n\
                 \x20   end\n\
                 \x20   set -gx {HOOK_VARIABLE} fish\n\
                 end\n",
                folder = fish_quote(folder),
                program = fish_quote(program),
            ),
            Self::Pwsh => format!(
                "# hotswap: show a session hotswap moved again in this terminal (hotswap remote).\n\
                 if (-not $global:HotswapPrompt) {{\n\
                 \x20   $global:HotswapKey = if ($IsWindows -or $env:OS -eq 'Windows_NT') {{ \"pid-$PID\" }} else {{\n\
                 \x20       ((tty) -replace '^/dev/', '') -replace '/', '_'\n\
                 \x20   }}\n\
                 \x20   $global:HotswapPrompt = $function:prompt\n\
                 \x20   function global:prompt {{\n\
                 \x20       if (Test-Path -LiteralPath (Join-Path {folder} $global:HotswapKey)) {{\n\
                 \x20           & {program} remote attach --queued $global:HotswapKey\n\
                 \x20       }}\n\
                 \x20       & $global:HotswapPrompt\n\
                 \x20   }}\n\
                 \x20   $env:{HOOK_VARIABLE} = 'pwsh'\n\
                 }}\n",
                folder = powershell_quote(folder),
                program = powershell_quote(program),
            ),
        }
    }
}

/// A path as one word for a POSIX shell: in single quotes, each single quote closed, escaped, and opened.
fn posix_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}

/// A path as one word for fish, whose single quotes take `\'` and `\\` inside them.
fn fish_quote(path: &Path) -> String {
    let text = path.display().to_string().replace('\\', r"\\").replace('\'', r"\'");
    format!("'{text}'")
}

/// A path as one word for PowerShell, whose single quotes take a doubled quote inside them.
fn powershell_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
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
    fn a_key_from_a_shell_must_be_a_plain_file_name() {
        assert!(TerminalKey::parse("ttys004").is_some());
        assert!(TerminalKey::parse("pid-12").is_some());
        for bad in ["", ".", "..", "../x", "a/b", "a b", "a\\b"] {
            assert_eq!(TerminalKey::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_shell_is_named_by_its_path() {
        assert_eq!(Shell::from_path("/bin/zsh"), Some(Shell::Zsh));
        assert_eq!(Shell::from_path("/opt/homebrew/bin/fish"), Some(Shell::Fish));
        assert_eq!(
            Shell::from_path(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            Some(Shell::Pwsh)
        );
        assert_eq!(Shell::from_path("/bin/tcsh"), None);
    }

    #[test]
    fn each_hook_checks_its_terminals_file_and_runs_the_queued_attach() {
        let program = Path::new("/u/.local/bin/hotswap");
        let folder = Path::new("/u/Library/Application Support/hotswap/attach");
        for shell in Shell::ALL {
            let hook = shell.hook(program, folder);
            assert!(hook.contains("remote attach --queued"), "{shell:?}");
            assert!(hook.contains(HOOK_VARIABLE), "{shell:?}");
            assert!(hook.contains("Application Support"), "{shell:?}");
        }
        let zsh = Shell::Zsh.hook(program, folder);
        assert!(zsh.contains("[[ -e '/u/Library/Application Support/hotswap/attach'/$_hotswap_key ]]"));
        assert!(zsh.contains("'/u/.local/bin/hotswap' remote attach --queued \"$_hotswap_key\""));
    }

    #[test]
    fn quotes_in_paths_stay_inside_one_word() {
        assert_eq!(posix_quote(Path::new("/a'b")), r"'/a'\''b'");
        assert_eq!(fish_quote(Path::new("/a'b")), r"'/a\'b'");
        assert_eq!(powershell_quote(Path::new("C:\\a'b")), "'C:\\a''b'");
    }
}
