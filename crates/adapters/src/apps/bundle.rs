//! An app known by the bundle the settings name: whether it runs, quitting it, and opening it.

use std::path::{Path, PathBuf};

use hotswap_core::switching::Reopen;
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

    pub(super) fn shows_window(&self) -> Result<bool, PortError> {
        self.installed().map_or(Ok(false), shows_window)
    }

    pub(super) fn open(&self, how: Reopen) -> Result<(), PortError> {
        match (self.installed(), &self.0) {
            (Some(bundle), _) => open(bundle, how),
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
    Ok(!bundle_processes(bundle)?.is_empty())
}

/// The processes that run the bundle's own executable.
#[cfg(target_os = "macos")]
fn bundle_processes(bundle: &Path) -> Result<Vec<u32>, PortError> {
    let main = bundle.join("Contents/MacOS");
    processes::matching(ProcessRefreshKind::nothing().with_exe(UpdateKind::Always), |process| {
        process.exe().is_some_and(|exe| exe.starts_with(&main))
    })
}

/// Counts the windows on screen of the processes named in its arguments, from the window server's list, which
/// sends the app no Apple event and so needs no permission. `1` and `0` are
/// `kCGWindowListOptionOnScreenOnly` and `kCGNullWindowID`; a menu bar icon is on a layer above 0.
#[cfg(target_os = "macos")]
const WINDOWS_SCRIPT: &str = "ObjC.import('CoreGraphics');
function run(argv) {
  const pids = argv.map(Number);
  const windows = ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo(1, 0)));
  return windows.filter((w) => pids.includes(w.kCGWindowOwnerPID) && w.kCGWindowLayer === 0).length;
}";

#[cfg(target_os = "macos")]
fn shows_window(bundle: &Path) -> Result<bool, PortError> {
    let pids: Vec<String> = bundle_processes(bundle)?.iter().map(u32::to_string).collect();
    if pids.is_empty() {
        return Ok(false);
    }
    let mut args = vec!["-l", "JavaScript", "-e", WINDOWS_SCRIPT];
    args.extend(pids.iter().map(String::as_str));
    let count = crate::command::run("osascript", &args)?;
    let count: u32 = count
        .trim()
        .parse()
        .map_err(|_| PortError::new(format!("the window count read {count:?}")))?;
    Ok(count > 0)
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

/// Opens the app; hidden, `-g` keeps it in the background and `-j` starts it without a window.
#[cfg(target_os = "macos")]
fn open(bundle: &Path, how: Reopen) -> Result<(), PortError> {
    let bundle = bundle.to_string_lossy();
    let args: &[&str] = match how {
        Reopen::Shown => &["-a", &bundle],
        Reopen::Hidden => &["-g", "-j", "-a", &bundle],
    };
    crate::command::run("open", args).map(drop)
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
fn shows_window(bundle: &Path) -> Result<bool, PortError> {
    Err(unsupported(bundle))
}

#[cfg(not(target_os = "macos"))]
fn open(bundle: &Path, _how: Reopen) -> Result<(), PortError> {
    Err(unsupported(bundle))
}

#[cfg(not(target_os = "macos"))]
fn unsupported(bundle: &Path) -> PortError {
    crate::unsupported(&format!("controlling {}", bundle.display()))
}
