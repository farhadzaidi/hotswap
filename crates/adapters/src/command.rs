//! Running an OS command and reading its answer.

use std::ffi::OsStr;
use std::path::Path;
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
