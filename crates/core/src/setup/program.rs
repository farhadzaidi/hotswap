//! Which path the hooks and the background service run hotswap by. `install` names the program it runs as,
//! wherever that is, so any way of putting hotswap on a machine works without a fixed install path.

use std::path::{Component, Path, PathBuf};

use thiserror::Error;

use crate::setup::hook_files;

/// Why the program can't be named in the hooks.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProgramError {
    #[error("hotswap's path, {}, isn't valid UTF-8, which the apps' hook files need", .0.display())]
    NotUtf8(PathBuf),
    /// hotswap knows its own hook entries by the program's name, so another name would leave entries it
    /// can't find to update or remove.
    #[error("{} must be named {expected} for hotswap to know its own hooks; rename it, then run it again", .path.display())]
    Misnamed { path: PathBuf, expected: &'static str },
}

/// The program's file name on this OS.
pub const PROGRAM_FILE: &str = if cfg!(windows) { "hotswap.exe" } else { "hotswap" };

/// The path the hooks and the background service run hotswap by: `ran`, the path the person started it by,
/// when that leads to this running program, else `running`, the path the OS reports for it. Either is made
/// absolute against `cwd`.
///
/// The path the person ran wins even when it is a link, because a link is what stays put: Homebrew's
/// `bin/hotswap` keeps its path across `brew upgrade` while the file it leads to moves to each version's
/// own folder, which the next cleanup deletes. A path that stays put also keeps the hook commands the same,
/// so Codex keeps its approval of them.
///
/// # Errors
///
/// Returns an error when the path isn't valid UTF-8, or the program isn't named `hotswap`.
pub fn hook_program(ran: Option<&Path>, running: &Path, cwd: &Path) -> Result<String, ProgramError> {
    let path = absolute(ran.unwrap_or(running), cwd);
    if !hook_files::is_hotswap_program(&path.to_string_lossy()) {
        return Err(ProgramError::Misnamed {
            path,
            expected: PROGRAM_FILE,
        });
    }
    path.into_os_string()
        .into_string()
        .map_err(|path| ProgramError::NotUtf8(path.into()))
}

/// `path` made absolute against `cwd`, without the `.` folders a path such as `./hotswap` has. A `..` stays,
/// since dropping it would be wrong where the folder before it is a link.
pub fn absolute(path: &Path, cwd: &Path) -> PathBuf {
    cwd.join(path)
        .components()
        .filter(|component| *component != Component::CurDir)
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const CWD: &str = "/home/u";

    fn program(ran: Option<&str>, running: &str) -> Result<String, ProgramError> {
        hook_program(ran.map(Path::new), Path::new(running), Path::new(CWD))
    }

    #[test]
    fn the_path_the_person_ran_wins_over_where_its_link_leads() {
        assert_eq!(
            program(
                Some("/opt/homebrew/bin/hotswap"),
                "/opt/homebrew/Cellar/hotswap/1.0.0/bin/hotswap"
            ),
            Ok(String::from("/opt/homebrew/bin/hotswap"))
        );
    }

    #[test]
    fn without_a_path_the_person_ran_the_running_programs_own_path_is_used() {
        assert_eq!(
            program(None, "/home/u/.local/bin/hotswap"),
            Ok(String::from("/home/u/.local/bin/hotswap"))
        );
    }

    #[test]
    fn a_relative_path_is_made_absolute_without_its_dot_folders() {
        assert_eq!(
            program(Some("./bin/./hotswap"), "/x/hotswap"),
            Ok(String::from("/home/u/bin/hotswap"))
        );
        assert_eq!(
            program(Some("../v/hotswap"), "/x/hotswap"),
            Ok(String::from("/home/u/../v/hotswap"))
        );
    }

    #[test]
    fn a_program_with_another_name_is_refused_since_its_hooks_could_not_be_found_again() {
        let refused = program(Some("/tmp/hotswap-1.0.0"), "/tmp/hotswap-1.0.0");
        assert_eq!(
            refused,
            Err(ProgramError::Misnamed {
                path: PathBuf::from("/tmp/hotswap-1.0.0"),
                expected: "hotswap",
            })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "/tmp/hotswap-1.0.0 must be named hotswap for hotswap to know its own hooks; rename it, then run it \
             again"
        );
    }

    #[test]
    fn a_path_that_isnt_utf8_is_refused() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let path = Path::new(OsStr::from_bytes(b"/opt/\xff/hotswap"));
        assert!(matches!(
            hook_program(Some(path), path, Path::new(CWD)),
            Err(ProgramError::NotUtf8(_))
        ));
    }
}
