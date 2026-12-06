//! Finding an OS command, running it, and reading its answer.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hotswap_engine::ports::PortError;

use crate::io_error;

/// Runs `program` and returns what it printed. A failure carries the last line of its error output.
pub(crate) fn run<S: AsRef<OsStr>>(program: impl AsRef<OsStr>, args: &[S]) -> Result<String, PortError> {
    let program = Path::new(program.as_ref());
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(io_error(&format!("run {}", program.display())))?;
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

/// The first of the candidates that is there to run: itself when it is a path, or the first match on
/// `path` for a bare name.
pub(crate) fn find_program(candidates: &[PathBuf], path: Option<&OsStr>) -> Option<PathBuf> {
    candidates.iter().find_map(|candidate| locate(candidate, path))
}

fn locate(candidate: &Path, path: Option<&OsStr>) -> Option<PathBuf> {
    let bare = !candidate.is_absolute() && candidate.components().count() == 1;
    if !bare {
        return is_program(candidate).then(|| candidate.to_owned());
    }
    std::env::split_paths(path?)
        .map(|folder| folder.join(candidate).with_extension(std::env::consts::EXE_EXTENSION))
        .find(|path| is_program(path))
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
