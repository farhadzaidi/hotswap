//! Finding an OS command, running it, and reading its answer.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use hotswap_engine::ports::PortError;

use crate::io_error;

/// Runs `program` and returns what it printed. A failure carries the last line of its error output.
pub(crate) fn run<S: AsRef<OsStr>>(program: impl AsRef<OsStr>, args: &[S]) -> Result<String, PortError> {
    let program = Path::new(program.as_ref());
    let output = output(program, args)?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(PortError::new(format!(
        "{} failed ({}): {}",
        program.display(),
        output.status,
        stderr.lines().last().unwrap_or_default().trim()
    )))
}

/// Runs `program` and returns how it exited and what it printed, for a caller that reads a failure's exit
/// code or message. An error means it couldn't be run at all.
pub(crate) fn output<S: AsRef<OsStr>>(program: impl AsRef<OsStr>, args: &[S]) -> Result<Output, PortError> {
    let program = Path::new(program.as_ref());
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(io_error(&format!("run {}", program.display())))
}

/// Where a program named without a folder is looked for: the folders on `PATH`, and on Windows the
/// extensions in `PATHEXT`, which Windows tries in turn on a name that has none, so `claude` is found as
/// `claude.cmd`. Both come from the environment of the process that looks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProgramSearch {
    pub path: Option<OsString>,
    pub pathext: Option<OsString>,
}

/// The extensions Windows runs a program by when `PATHEXT` isn't set: its own default.
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC";

/// The first of the candidates that is there to run: itself when it is a path, or the first match on
/// `PATH` for a bare name.
pub(crate) fn find_program(candidates: &[PathBuf], search: &ProgramSearch) -> Option<PathBuf> {
    let extensions = if cfg!(windows) {
        windows_extensions(search.pathext.as_deref())
    } else {
        Vec::new()
    };
    find_among(candidates, search.path.as_deref(), &extensions)
}

/// The program to run for `program`: where the lookup finds it, so a `.cmd` found through `PATHEXT` runs,
/// which starting a bare name wouldn't find, or `program` as given when it isn't found.
pub fn program_to_run(program: &Path, search: &ProgramSearch) -> PathBuf {
    find_program(&[program.to_owned()], search).unwrap_or_else(|| program.to_owned())
}

/// The path the person started this program by, from its first argument `arg0`: the path it names, made
/// absolute against `cwd`, or where `PATH` finds a bare name, as the shell did. `None` when that doesn't
/// lead to `running`, this program itself, as when whatever started it gave it another first argument.
pub fn ran_as(arg0: &OsStr, cwd: &Path, running: &Path, search: &ProgramSearch) -> Option<PathBuf> {
    let found = hotswap_core::setup::program::absolute(&find_program(&[PathBuf::from(arg0)], search)?, cwd);
    let same = fs::canonicalize(&found).ok()? == fs::canonicalize(running).ok()?;
    same.then(|| as_on_disk(found))
}

/// `path` with its file name spelled as its folder has it. Windows' names ignore case, and a program found
/// through `PATHEXT` is named with `PATHEXT`'s spelling, as cmd.exe starts `hotswap` as `hotswap.EXE`.
#[cfg(windows)]
pub fn as_on_disk(path: PathBuf) -> PathBuf {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return path;
    };
    let Ok(entries) = fs::read_dir(folder) else {
        return path;
    };
    let names: Vec<OsString> = entries.flatten().map(|entry| entry.file_name()).collect();
    let spelled = names
        .iter()
        .find(|entry| entry.as_os_str() == name)
        .or_else(|| names.iter().find(|entry| entry.eq_ignore_ascii_case(name)));
    match spelled {
        Some(spelled) => path.with_file_name(spelled),
        None => path,
    }
}

/// Elsewhere a name is spelled one way only.
#[cfg(not(windows))]
pub fn as_on_disk(path: PathBuf) -> PathBuf {
    path
}

/// The extensions a program can be started by: a `.com` or `.exe` directly, a `.bat` or `.cmd` through
/// cmd.exe. `PATHEXT` also lists script hosts (`.vbs`, `.js`), which can't start a program as itself.
const RUNNABLE_EXTENSIONS: [&str; 4] = [".COM", ".EXE", ".BAT", ".CMD"];

/// The extensions `PATHEXT` lists that can be started, in order, or Windows' default ones when it is unset
/// or empty.
fn windows_extensions(pathext: Option<&OsStr>) -> Vec<String> {
    let listed = pathext.map(|pathext| pathext.to_string_lossy().into_owned());
    let list = listed
        .as_deref()
        .filter(|list| !list.trim().is_empty())
        .unwrap_or(DEFAULT_PATHEXT);
    list.split(';')
        .map(str::trim)
        .filter(|extension| {
            RUNNABLE_EXTENSIONS
                .iter()
                .any(|runnable| runnable.eq_ignore_ascii_case(extension))
        })
        .map(str::to_owned)
        .collect()
}

/// The lookup, with the extensions to try on a name that has none: none on Unix, where a name is its file.
fn find_among(candidates: &[PathBuf], path: Option<&OsStr>, extensions: &[String]) -> Option<PathBuf> {
    candidates
        .iter()
        .find_map(|candidate| locate(candidate, path, extensions))
}

fn locate(candidate: &Path, path: Option<&OsStr>, extensions: &[String]) -> Option<PathBuf> {
    let names = file_names(candidate, extensions);
    let bare = !candidate.is_absolute() && candidate.components().count() == 1;
    if !bare {
        return names.into_iter().find(|name| is_program(name));
    }
    std::env::split_paths(path?)
        .find_map(|folder| names.iter().map(|name| folder.join(name)).find(|path| is_program(path)))
}

/// The files a candidate may be, in the order they are tried: itself when it has an extension or there are
/// none to try, else itself with each extension.
fn file_names(candidate: &Path, extensions: &[String]) -> Vec<PathBuf> {
    if extensions.is_empty() || candidate.extension().is_some() {
        return vec![candidate.to_owned()];
    }
    extensions
        .iter()
        .map(|extension| {
            let mut name = candidate.as_os_str().to_owned();
            name.push(extension);
            PathBuf::from(name)
        })
        .collect()
}

/// Whether a program is there that can be run.
fn is_program(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && may_run(&metadata))
}

#[cfg(unix)]
fn may_run(metadata: &fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & crate::files::mode::EXECUTE_BITS != 0
}

/// Windows runs any file it can open as a program.
#[cfg(not(unix))]
fn may_run(_metadata: &fs::Metadata) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extensions(list: &[&str]) -> Vec<String> {
        list.iter().map(|extension| (*extension).to_owned()).collect()
    }

    #[test]
    fn pathext_lists_the_extensions_in_order_and_windows_default_stands_in_when_unset() {
        assert_eq!(
            windows_extensions(Some(OsStr::new(".EXE;.CMD;;.BAT "))),
            [".EXE", ".CMD", ".BAT"]
        );
        let default = windows_extensions(None);
        assert_eq!(default, [".COM", ".EXE", ".BAT", ".CMD"]);
        assert_eq!(windows_extensions(Some(OsStr::new(""))), default);
    }

    #[test]
    fn pathext_script_hosts_are_left_out_since_they_cant_start_a_program() {
        assert_eq!(
            windows_extensions(Some(OsStr::new(".js;.Cmd;.VBS;.exe;.WSF"))),
            [".Cmd", ".exe"]
        );
    }

    #[test]
    fn a_name_without_an_extension_is_tried_with_each_one() {
        let windows = extensions(&[".EXE", ".CMD"]);
        assert_eq!(
            file_names(Path::new("claude"), &windows),
            [PathBuf::from("claude.EXE"), PathBuf::from("claude.CMD")]
        );
        assert_eq!(
            file_names(Path::new("codex.exe"), &windows),
            [PathBuf::from("codex.exe")]
        );
        assert_eq!(file_names(Path::new("claude"), &[]), [PathBuf::from("claude")]);
    }

    /// A file that may be run, at `path`.
    fn program_at(path: &Path) {
        fs::write(path, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn an_npm_cmd_shim_on_path_is_found_through_pathext() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        // npm leaves a shell script without an extension beside the shim, which Windows can't run.
        program_at(&first.join("claude"));
        program_at(&second.join("claude.cmd"));
        let path = std::env::join_paths([&first, &second]).unwrap();
        let windows = extensions(&[".exe", ".cmd"]);

        assert_eq!(
            find_among(&[PathBuf::from("claude")], Some(&path), &windows),
            Some(second.join("claude.cmd"))
        );
        assert_eq!(
            find_among(&[first.join("claude")], None, &windows),
            None,
            "a path without an extension is tried with each one too"
        );
        assert_eq!(
            find_among(&[PathBuf::from("claude")], Some(&path), &[]),
            Some(first.join("claude"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_path_the_person_ran_is_kept_only_when_it_leads_to_the_running_program() {
        let dir = tempfile::tempdir().unwrap();
        let (cellar, bin, other) = (
            dir.path().join("cellar"),
            dir.path().join("bin"),
            dir.path().join("other"),
        );
        for folder in [&cellar, &bin, &other] {
            fs::create_dir(folder).unwrap();
        }
        let running = cellar.join("hotswap");
        program_at(&running);
        std::os::unix::fs::symlink(&running, bin.join("hotswap")).unwrap();
        program_at(&other.join("hotswap"));
        let search = |folders: &[&PathBuf]| ProgramSearch {
            path: Some(std::env::join_paths(folders).unwrap()),
            pathext: None,
        };
        let ran = |arg0: &OsStr, folders: &[&PathBuf]| ran_as(arg0, dir.path(), &running, &search(folders));

        let link = bin.join("hotswap");
        assert_eq!(ran(link.as_os_str(), &[]), Some(link.clone()), "a link, by its path");
        assert_eq!(
            ran(OsStr::new("hotswap"), &[&bin]),
            Some(link.clone()),
            "a link, found on PATH"
        );
        assert_eq!(
            ran(OsStr::new("hotswap"), &[&other, &bin]),
            None,
            "PATH finds another hotswap first"
        );
        assert_eq!(
            ran(OsStr::new("-hotswap"), &[&bin]),
            None,
            "a first argument that names nothing"
        );
    }

    #[test]
    fn a_program_that_is_found_runs_from_where_it_is_found_and_one_that_isnt_runs_as_named() {
        let dir = tempfile::tempdir().unwrap();
        program_at(&dir.path().join("claude"));
        let search = ProgramSearch {
            path: Some(dir.path().as_os_str().to_owned()),
            pathext: None,
        };
        if cfg!(unix) {
            assert_eq!(program_to_run(Path::new("claude"), &search), dir.path().join("claude"));
        }
        assert_eq!(program_to_run(Path::new("missing"), &search), PathBuf::from("missing"));
    }
}
