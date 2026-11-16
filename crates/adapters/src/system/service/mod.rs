//! The background service that starts the daemon at login and restarts it when it fails: a launchd agent on
//! macOS, a systemd user unit on Linux, and a Task Scheduler task that runs at logon on Windows. Each is a
//! short file, written by hand, and a few commands.

mod launchd;
mod systemd;
mod task_scheduler;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use hotswap_core::setup::ServiceState;
use hotswap_engine::ports::PortError;

pub use self::launchd::Launchd;
pub use self::systemd::Systemd;
pub use self::task_scheduler::TaskScheduler;
use crate::env::Env;
use crate::files::{self, Owner};
use crate::io_error;

/// What the service runs hotswap with.
const ARGS: &str = "daemon";

const DESCRIPTION: &str = "hotswap daemon";

/// What the service runs: `<program> daemon`, with the variables it needs from the installing shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    program: PathBuf,
    env: Vec<(&'static str, OsString)>,
}

impl ServiceSpec {
    /// The daemon at `program`. A service doesn't get the environment of the shell that installed it, so
    /// `PATH` goes along, for the daemon to find the same `codex`, and `HOTSWAP_HOME` and `CODEX_HOME` go
    /// along when they were set.
    pub fn new(program: PathBuf, env: &Env) -> Self {
        let mut vars = Vec::new();
        if let Some(path) = &env.path {
            vars.push(("PATH", path.clone()));
        }
        if let Some(home) = &env.folders.moved_to {
            vars.push(("HOTSWAP_HOME", home.clone().into_os_string()));
        }
        if env.codex_home != env.home.join(".codex") {
            vars.push(("CODEX_HOME", env.codex_home.clone().into_os_string()));
        }
        Self { program, env: vars }
    }
}

/// The OS's service manager, as far as hotswap uses it.
pub trait BackgroundService {
    /// Whether the service's file exists. Runs no command.
    fn is_installed(&self) -> bool;

    /// Whether the service is installed, and whether the service manager has it loaded.
    fn status(&self) -> ServiceState;

    /// Writes the service's file and (re)starts the service, so the daemon runs the program now.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written or the service manager refuses it.
    fn install(&self, spec: &ServiceSpec) -> Result<(), PortError>;

    /// Stops the service and removes its file.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be removed.
    fn uninstall(&self) -> Result<(), PortError>;

    /// Starts the installed service.
    ///
    /// # Errors
    ///
    /// Returns an error when the service manager can't start it.
    fn start(&self) -> Result<(), PortError>;

    /// Stops the running program and starts it again.
    ///
    /// # Errors
    ///
    /// Returns an error when the service manager can't restart it.
    fn restart(&self) -> Result<(), PortError>;
}

/// The background service of this OS.
#[cfg(target_os = "macos")]
pub type SystemService = Launchd;
#[cfg(target_os = "linux")]
pub type SystemService = Systemd;
#[cfg(windows)]
pub type SystemService = TaskScheduler;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub type SystemService = Unsupported;

/// The OSes without a background service yet.
pub struct Unsupported;

impl Unsupported {
    pub fn new(_env: &Env) -> Self {
        Self
    }

    fn error() -> PortError {
        PortError::new("the background service is not supported on this OS yet")
    }
}

impl BackgroundService for Unsupported {
    fn is_installed(&self) -> bool {
        false
    }

    fn status(&self) -> ServiceState {
        ServiceState::Unsupported
    }

    fn install(&self, _spec: &ServiceSpec) -> Result<(), PortError> {
        Err(Self::error())
    }

    fn uninstall(&self) -> Result<(), PortError> {
        Err(Self::error())
    }

    fn start(&self) -> Result<(), PortError> {
        Err(Self::error())
    }

    fn restart(&self) -> Result<(), PortError> {
        Err(Self::error())
    }
}

fn write_file(path: &Path, contents: &str) -> Result<(), PortError> {
    if let Some(folder) = path.parent() {
        files::create_private_dir(folder).map_err(io_error("create the service's folder"))?;
    }
    files::write_atomic(path, contents.as_bytes(), Owner::Private).map_err(io_error("write the service's file"))
}

fn xml_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            c => escaped.push(c),
        }
    }
    escaped
}

/// The environment and spec every backend's tests start from.
#[cfg(test)]
mod testing {
    use std::path::{Path, PathBuf};

    use super::ServiceSpec;
    use crate::env::{Env, Folders};

    pub(super) fn env(moved: bool, codex_home: &str) -> Env {
        Env {
            home: PathBuf::from("/Users/u"),
            user: None,
            codex_home: PathBuf::from(codex_home),
            folders: if moved {
                Folders::moved_to(PathBuf::from("/tmp/hs & co"))
            } else {
                Folders::defaults(Path::new("/Users/u"))
            },
            path: None,
        }
    }

    pub(super) fn with_path(env: Env, path: &str) -> Env {
        Env {
            path: Some(path.into()),
            ..env
        }
    }

    pub(super) fn spec() -> ServiceSpec {
        ServiceSpec::new(
            PathBuf::from("/Users/u/.local/bin/hotswap"),
            &env(false, "/Users/u/.codex"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{env, spec, with_path};
    use super::*;

    #[test]
    fn the_service_carries_the_install_path_and_only_the_folder_variables_that_were_set() {
        assert_eq!(spec().env.len(), 0);
        let moved = ServiceSpec::new(
            PathBuf::from("/x/hotswap"),
            &with_path(env(true, "/elsewhere/codex"), "/opt/homebrew/bin:/usr/bin"),
        );
        assert_eq!(
            moved.env,
            [
                ("PATH", OsString::from("/opt/homebrew/bin:/usr/bin")),
                ("HOTSWAP_HOME", OsString::from("/tmp/hs & co")),
                ("CODEX_HOME", OsString::from("/elsewhere/codex"))
            ]
        );
    }
}
