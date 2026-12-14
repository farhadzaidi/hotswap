//! How `uninstall` removes hotswap itself: the way it was installed, judged from where the running program
//! is, and with it what the install script added to put it on `PATH`.

use std::path::{Component, Path, PathBuf};

use crate::setup::program::PROGRAM_FILE;

/// Where the install script puts the program, on this OS: `~/.local/bin/hotswap`, or on Windows
/// `%LOCALAPPDATA%\Programs\hotswap\hotswap.exe`, given `local_app_data`.
pub fn script_path(home: &Path, local_app_data: &Path) -> PathBuf {
    if cfg!(windows) {
        local_app_data.join("Programs").join("hotswap").join(PROGRAM_FILE)
    } else {
        home.join(".local").join("bin").join(PROGRAM_FILE)
    }
}

/// How the running program was installed, which says how `uninstall` removes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installation {
    /// The install script put it at its install path, which hotswap owns: `uninstall` deletes it, and the
    /// `PATH` line or entry the script added.
    Script,
    /// Homebrew keeps it in its Cellar under `prefix`, whose `bin/brew` removes it.
    Homebrew { prefix: PathBuf },
    /// Anywhere else, which hotswap didn't put there and leaves to the person.
    Elsewhere,
}

/// How the program at `running`, the running program's own path with every link resolved, was installed.
/// `script_path` is where the install script puts it, with its folder's links resolved but not the file's
/// own: a link put there leads to a program somewhere else, which isn't the script's to remove.
pub fn installation(running: &Path, script_path: &Path) -> Installation {
    if running == script_path {
        return Installation::Script;
    }
    homebrew_prefix(running).map_or(Installation::Elsewhere, |prefix| Installation::Homebrew { prefix })
}

/// The Homebrew prefix whose Cellar holds `running`, laid out as `<prefix>/Cellar/hotswap/<version>/bin/hotswap`.
/// The links Homebrew runs it by, `<prefix>/bin/hotswap` and `<prefix>/opt/hotswap/bin/hotswap`, lead there.
fn homebrew_prefix(running: &Path) -> Option<PathBuf> {
    let parts: Vec<Component> = running.components().collect();
    let [prefix @ .., cellar, formula, Component::Normal(_), bin, program] = parts.as_slice() else {
        return None;
    };
    let named = |component: &Component, name: &str| component.as_os_str() == name;
    let laid_out = named(cellar, CELLAR_FOLDER)
        && named(formula, HOMEBREW_FORMULA)
        && named(bin, BIN_FOLDER)
        && named(program, PROGRAM_FILE)
        && prefix.iter().any(|component| matches!(component, Component::Normal(_)));
    laid_out.then(|| prefix.iter().collect())
}

/// Homebrew's name for hotswap's formula.
const HOMEBREW_FORMULA: &str = "hotswap";
/// Homebrew's folder of installed formulae, in its prefix.
const CELLAR_FOLDER: &str = "Cellar";
/// The folder of a formula's programs, in its version's folder, and of Homebrew's own `brew` in its prefix.
const BIN_FOLDER: &str = "bin";
/// Homebrew's own program, in its prefix's `bin`.
const BREW_PROGRAM: &str = "brew";

/// The `brew` of the Homebrew under `prefix`, which removes what it installed there.
pub fn brew(prefix: &Path) -> PathBuf {
    prefix.join(BIN_FOLDER).join(BREW_PROGRAM)
}

/// The arguments `brew` removes hotswap with.
pub const BREW_UNINSTALL: [&str; 2] = ["uninstall", HOMEBREW_FORMULA];

/// The comment on the line the install script adds to a shell's startup file to put its install folder on
/// `PATH`. `uninstall` removes only lines that carry it.
pub const PATH_LINE_MARKER: &str = "added by the hotswap installer";

/// The file fish reads for the install script's `PATH` line, in its `conf.d` folder.
const FISH_FILE: &str = "hotswap.fish";

/// A shell startup file the install script may have added its `PATH` line to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupFile {
    pub path: PathBuf,
    /// The script wrote the whole file, as it does for fish, so the file goes rather than the line.
    pub whole: bool,
}

/// Every startup file the install script may have added its `PATH` line to, for any shell: `~/.bashrc`,
/// `~/.bash_profile`, `.zshrc` in `zdotdir` (else the home folder), `~/.profile`, and fish's
/// `conf.d/hotswap.fish` in `config` (`XDG_CONFIG_HOME`, else `~/.config`).
pub fn startup_files(home: &Path, zdotdir: Option<&Path>, config: Option<&Path>) -> Vec<StartupFile> {
    let line = |path: PathBuf| StartupFile { path, whole: false };
    let config = config.map_or_else(|| home.join(".config"), Path::to_path_buf);
    vec![
        line(home.join(".bashrc")),
        line(home.join(".bash_profile")),
        line(zdotdir.unwrap_or(home).join(".zshrc")),
        line(home.join(".profile")),
        StartupFile {
            path: config.join("fish").join("conf.d").join(FISH_FILE),
            whole: true,
        },
    ]
}

/// The startup file's text without the install script's `PATH` line, or `None` when it has none. The blank
/// line the script put before its line goes with it; every other line stays as it was.
pub fn without_path_line(text: &str) -> Option<String> {
    if !text.contains(PATH_LINE_MARKER) {
        return None;
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let marked = |line: &&str| line.contains(PATH_LINE_MARKER);
    let kept = lines.iter().enumerate().filter(|(i, line)| {
        let blank_before_marked = line.trim().is_empty() && lines.get(i + 1).is_some_and(marked);
        !marked(line) && !blank_before_marked
    });
    Some(kept.map(|(_, line)| *line).collect())
}

/// The user's `Path`, as Windows keeps it, unexpanded, without its entries for `folder`, or `None` when it
/// has none. An entry is compared expanded, without case, and without a trailing backslash, as Windows
/// finds programs; `lookup` gives an environment variable's value. Every other entry stays as written.
pub fn user_path_without(value: &str, folder: &str, lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    let normal = |entry: &str| entry.trim_end_matches('\\').to_lowercase();
    let folder = normal(folder);
    let entries: Vec<&str> = value.split(';').filter(|entry| !entry.is_empty()).collect();
    let kept: Vec<&str> = entries
        .iter()
        .copied()
        .filter(|entry| normal(&expand(entry, &lookup)) != folder)
        .collect();
    (kept.len() != entries.len()).then(|| kept.join(";"))
}

/// `entry` with each `%NAME%` replaced by the variable's value, and a name that isn't set left as written.
fn expand(entry: &str, lookup: &impl Fn(&str) -> Option<String>) -> String {
    let mut expanded = String::new();
    let mut rest = entry;
    while let Some(start) = rest.find('%') {
        let Some(length) = rest[start + 1..].find('%') else {
            break;
        };
        let name = &rest[start + 1..start + 1 + length];
        expanded.push_str(&rest[..start]);
        match lookup(name).filter(|_| !name.is_empty()) {
            Some(value) => expanded.push_str(&value),
            None => expanded.push_str(&rest[start..start + length + 2]),
        }
        rest = &rest[start + length + 2..];
    }
    expanded.push_str(rest);
    expanded
}

/// The name the running program takes when it is moved aside, in its own folder, until it can be deleted:
/// Windows can't delete a running program, but can rename it. The install script deletes such files too.
pub fn moved_aside(pid: u32) -> String {
    format!("{PROGRAM_FILE}.{pid}.old")
}

/// How long, in seconds, the removal after exit keeps trying while another hotswap process, such as the
/// daemon that just stopped, still holds a file.
pub const REMOVAL_WAIT_SECONDS: u32 = 30;

/// The PowerShell that removes the install folder once the process `pid` exits: it waits for that process,
/// then deletes the folder's `.old` files, the moved-aside program among them, and then the folder once it
/// is empty, trying again while another process holds a file. A reinstall meanwhile writes a new program,
/// which isn't an `.old` file, so it stays, and so does the folder.
pub fn removal_after_exit(pid: u32, folder: &Path) -> String {
    let folder = quoted(folder);
    format!(
        "Wait-Process -Id {pid} -ErrorAction SilentlyContinue; \
         $deadline = (Get-Date).AddSeconds({REMOVAL_WAIT_SECONDS}); \
         while ($true) {{ \
         Get-ChildItem -LiteralPath {folder} -Filter '*.old' -Force -ErrorAction SilentlyContinue | \
         Remove-Item -Force -ErrorAction SilentlyContinue; \
         try {{ [System.IO.Directory]::Delete({folder}) }} catch {{ }}; \
         if (-not (Test-Path -LiteralPath {folder}) -or \
         -not (Get-ChildItem -LiteralPath {folder} -Filter '*.old' -Force -ErrorAction SilentlyContinue) -or \
         (Get-Date) -ge $deadline) {{ break }}; \
         Start-Sleep -Milliseconds 500 }}"
    )
}

/// `path` as a single-quoted PowerShell string, in which only a quote needs doubling.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    mod unix {
        use super::*;

        const SCRIPT: &str = "/home/u/.local/bin/hotswap";

        fn judged(running: &str) -> Installation {
            installation(Path::new(running), Path::new(SCRIPT))
        }

        #[test]
        fn the_program_at_the_install_scripts_path_is_the_scripts_to_remove() {
            assert_eq!(judged("/home/u/.local/bin/hotswap"), Installation::Script);
        }

        #[test]
        fn a_program_in_homebrews_cellar_is_homebrews_on_macos_and_linux() {
            for (running, prefix) in [
                ("/opt/homebrew/Cellar/hotswap/1.2.0/bin/hotswap", "/opt/homebrew"),
                ("/usr/local/Cellar/hotswap/1.2.0_1/bin/hotswap", "/usr/local"),
                (
                    "/home/linuxbrew/.linuxbrew/Cellar/hotswap/1.2.0/bin/hotswap",
                    "/home/linuxbrew/.linuxbrew",
                ),
                ("/home/u/.brew/Cellar/hotswap/1.2.0/bin/hotswap", "/home/u/.brew"),
            ] {
                assert_eq!(
                    judged(running),
                    Installation::Homebrew {
                        prefix: PathBuf::from(prefix)
                    },
                    "{running}"
                );
            }
            assert_eq!(
                brew(Path::new("/opt/homebrew")),
                PathBuf::from("/opt/homebrew/bin/brew")
            );
        }

        #[test]
        fn anything_else_is_elsewhere_even_beside_homebrew_or_in_a_folder_like_its() {
            for running in [
                "/opt/homebrew/bin/hotswap",
                "/usr/local/bin/hotswap",
                "/home/u/code/hotswap/target/release/hotswap",
                "/opt/homebrew/Cellar/other/1.0.0/bin/hotswap",
                "/opt/homebrew/Cellar/hotswap/1.0.0/libexec/hotswap",
                "/opt/homebrew/Cellar/hotswap/1.0.0/bin/hotswap-old",
                "/Cellar/hotswap/1.0.0/bin/hotswap",
                "/home/v/.local/bin/hotswap",
            ] {
                assert_eq!(judged(running), Installation::Elsewhere, "{running}");
            }
        }
    }

    #[test]
    fn the_startup_files_cover_every_shell_the_script_writes_for() {
        let files = startup_files(Path::new("/h"), None, None);
        let paths: Vec<_> = files.iter().map(|file| (file.path.clone(), file.whole)).collect();
        assert_eq!(
            paths,
            [
                (PathBuf::from("/h/.bashrc"), false),
                (PathBuf::from("/h/.bash_profile"), false),
                (PathBuf::from("/h/.zshrc"), false),
                (PathBuf::from("/h/.profile"), false),
                (PathBuf::from("/h/.config/fish/conf.d/hotswap.fish"), true),
            ]
        );
        let moved = startup_files(Path::new("/h"), Some(Path::new("/z")), Some(Path::new("/c")));
        assert_eq!(moved[2].path, PathBuf::from("/z/.zshrc"));
        assert_eq!(moved[4].path, PathBuf::from("/c/fish/conf.d/hotswap.fish"));
    }

    #[test]
    fn only_the_marked_path_line_and_the_blank_line_before_it_go() {
        let text = "alias ll='ls -l'\n\nexport PATH=\"$HOME/.local/bin:$PATH\" # added by the hotswap installer\n";
        assert_eq!(without_path_line(text).as_deref(), Some("alias ll='ls -l'\n"));
        let between = "a\n\nexport PATH=\"x:$PATH\" # added by the hotswap installer\n\nb\n";
        assert_eq!(without_path_line(between).as_deref(), Some("a\n\nb\n"));
        let own = "export PATH=\"$HOME/.local/bin:$PATH\"\n";
        assert_eq!(without_path_line(own), None, "an unmarked line is the person's own");
        let unended = "a\nexport PATH=\"x:$PATH\" # added by the hotswap installer";
        assert_eq!(without_path_line(unended).as_deref(), Some("a\n"));
    }

    #[test]
    fn the_install_folder_comes_off_the_user_path_expanded_and_without_case() {
        let lookup = |name: &str| (name == "LOCALAPPDATA").then(|| String::from(r"C:\Users\u\AppData\Local"));
        let folder = r"C:\Users\u\AppData\Local\Programs\hotswap";
        assert_eq!(
            user_path_without(
                r"%USERPROFILE%\bin;C:\Users\U\AppData\Local\Programs\hotswap\;C:\tools",
                folder,
                lookup
            )
            .as_deref(),
            Some(r"%USERPROFILE%\bin;C:\tools")
        );
        assert_eq!(
            user_path_without(r"C:\tools;%LOCALAPPDATA%\Programs\hotswap", folder, lookup).as_deref(),
            Some(r"C:\tools")
        );
        assert_eq!(user_path_without(r"C:\tools;%UNSET%\x", folder, lookup), None);
        assert_eq!(
            user_path_without(r"C:\Users\u\AppData\Local\Programs\hotswap-old", folder, lookup),
            None
        );
    }

    #[test]
    fn the_removal_after_exit_waits_for_the_process_and_deletes_only_old_files_and_an_empty_folder() {
        assert_eq!(
            moved_aside(42),
            if cfg!(windows) {
                "hotswap.exe.42.old"
            } else {
                "hotswap.42.old"
            }
        );
        let script = removal_after_exit(42, Path::new(r"C:\Users\o'neil\AppData\Local\Programs\hotswap"));
        assert!(
            script.starts_with("Wait-Process -Id 42 -ErrorAction SilentlyContinue; "),
            "{script}"
        );
        assert!(
            script.contains(
                r"Get-ChildItem -LiteralPath 'C:\Users\o''neil\AppData\Local\Programs\hotswap' -Filter '*.old'"
            ),
            "{script}"
        );
        assert!(
            script.contains(r"[System.IO.Directory]::Delete('C:\Users\o''neil\AppData\Local\Programs\hotswap')"),
            "{script}"
        );
        assert!(script.contains("AddSeconds(30)"), "{script}");
        assert!(!script.contains("-Recurse"), "{script}");
    }
}
