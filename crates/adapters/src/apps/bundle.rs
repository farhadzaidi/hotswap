//! An app known by the bundle the settings name: whether it runs, quitting it, and opening it.

use std::path::{Path, PathBuf};

use hotswap_engine::ports::PortError;
#[cfg(target_os = "macos")]
use sysinfo::{ProcessRefreshKind, UpdateKind};

#[cfg(target_os = "macos")]
use crate::system::processes;

/// One app, known only by the bundle the settings name. Only a process inside that bundle counts as the
/// app, and only that bundle is quit or opened, so a copy of the app elsewhere is never touched. A bundle
/// that doesn't exist, or an app with no bundle on this OS, isn't installed: it never runs, and nothing is
/// quit or opened.
pub(super) struct Bundle(Option<PathBuf>);

impl Bundle {
    pub(super) fn new(bundle: Option<PathBuf>) -> Self {
        Self(bundle)
    }

    pub(super) fn is_running(&self) -> Result<bool, PortError> {
        self.installed().map_or(Ok(false), bundle_runs)
    }

    pub(super) fn ask_to_quit(&self) -> Result<(), PortError> {
        self.installed().map_or(Ok(()), ask_to_quit)
    }

    pub(super) fn open(&self) -> Result<(), PortError> {
        match (self.installed(), &self.0) {
            (Some(bundle), _) => open(bundle),
            (None, Some(bundle)) => Err(PortError::new(format!("{} isn't installed", bundle.display()))),
            (None, None) => Err(PortError::new("the app isn't made for this OS, so it isn't installed")),
        }
    }

    /// The bundle, when it is there.
    fn installed(&self) -> Option<&Path> {
        self.0.as_deref().filter(|bundle| bundle.is_dir())
    }
}

/// Whether a process runs the bundle's own executable.
#[cfg(target_os = "macos")]
fn bundle_runs(bundle: &Path) -> Result<bool, PortError> {
    let main = bundle.join("Contents/MacOS");
    processes::any(ProcessRefreshKind::nothing().with_exe(UpdateKind::Always), |process| {
        process.exe().is_some_and(|exe| exe.starts_with(&main))
    })
}

#[cfg(target_os = "macos")]
fn ask_to_quit(bundle: &Path) -> Result<(), PortError> {
    // Telling an app that isn't running anything would launch it, so only a running one is asked.
    let script = "if application (item 1 of argv) is running then tell application (item 1 of argv) to quit";
    crate::command::run(
        "osascript",
        &[
            "-e",
            "on run argv",
            "-e",
            script,
            "-e",
            "end run",
            &bundle.to_string_lossy(),
        ],
    )
    .map(drop)
}

#[cfg(target_os = "macos")]
fn open(bundle: &Path) -> Result<(), PortError> {
    crate::command::run("open", &["-a", &bundle.to_string_lossy()]).map(drop)
}

#[cfg(not(target_os = "macos"))]
fn bundle_runs(bundle: &Path) -> Result<bool, PortError> {
    Err(unsupported(bundle))
}

#[cfg(not(target_os = "macos"))]
fn ask_to_quit(bundle: &Path) -> Result<(), PortError> {
    Err(unsupported(bundle))
}

#[cfg(not(target_os = "macos"))]
fn open(bundle: &Path) -> Result<(), PortError> {
    Err(unsupported(bundle))
}

#[cfg(not(target_os = "macos"))]
fn unsupported(bundle: &Path) -> PortError {
    crate::unsupported(&format!("controlling {}", bundle.display()))
}
