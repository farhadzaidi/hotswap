//! The background service that starts the daemon at login and restarts it when it fails: a launchd agent on
//! macOS, a systemd user unit on Linux, and a Task Scheduler task that runs at logon on Windows. Each is a
//! short file, written by hand, and a few commands.

mod launchd;
mod systemd;
mod task_scheduler;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use hotswap_core::paths::{CODEX_FOLDER, CODEX_HOME_VAR, HOTSWAP_HOME_VAR};
use hotswap_core::setup::ServiceState;
use hotswap_engine::ports::PortError;

pub use self::launchd::Launchd;
pub use self::systemd::Systemd;
pub use self::task_scheduler::TaskScheduler;
use hotswap_core::paths::PATH_VAR;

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
            vars.push((PATH_VAR, path.clone()));
        }
        if let Some(home) = &env.folders.moved_to {
            vars.push((HOTSWAP_HOME_VAR, home.clone().into_os_string()));
        }
        if env.codex_home != env.home.join(CODEX_FOLDER) {
            vars.push((CODEX_HOME_VAR, env.codex_home.clone().into_os_string()));
        }
        Self { program, env: vars }
    }
}

/// The OS's service manager, as far as hotswap uses it. The service is per user, not per home, so it
/// counts as installed only for the home whose daemon it runs.
pub trait BackgroundService {
    /// Whether the service's file exists and runs this home's daemon. Runs no command.
    fn is_installed(&self) -> bool;

    /// Whether the service is installed, for this home or another, and whether the service manager has
    /// this home's loaded.
    fn status(&self) -> ServiceState;

    /// Writes the service's file and (re)starts the service, so the daemon runs the program now.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written or the service manager refuses it.
    fn install(&self, spec: &ServiceSpec) -> Result<(), PortError>;

    /// Stops the service and removes its file, when it is this home's. The file goes only once the service
    /// manager no longer has the service, since it marks the service as this home's to remove.
    ///
    /// # Errors
    ///
    /// Returns an error when the service manager can't remove the service, or the file can't be removed.
    fn uninstall(&self) -> Result<(), PortError>;

    /// Starts the installed service.
    ///
    /// # Errors
    ///
    /// Returns an error when the service manager can't start it.
    fn start(&self) -> Result<(), PortError>;

    /// The user whose services the service manager stops while they are logged out, so the service doesn't
    /// keep switching then; `None` when it keeps them running, when that is unknown, and on OSes where a
    /// service always runs while its user is logged in.
    fn stops_at_logout(&self) -> Option<String> {
        None
    }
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
}

/// Whose daemon an installed service runs, as its file says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Installation {
    Absent,
    ThisHome,
    OtherHome,
}

impl Installation {
    /// What the service's file at `path` says, with `recorded_home` finding the `HOTSWAP_HOME` it records
    /// in its contents, compared with `moved_to`, this home's.
    fn read(path: &Path, moved_to: Option<&Path>, recorded_home: impl FnOnce(&str) -> Option<String>) -> Self {
        match files::read_optional(path) {
            Ok(None) => Self::Absent,
            Ok(Some(contents)) => {
                if same_home(recorded_home(&String::from_utf8_lossy(&contents)).as_deref(), moved_to) {
                    Self::ThisHome
                } else {
                    Self::OtherHome
                }
            }
            // A file that can't be read can't be shown to be this home's, so it is left alone.
            Err(_) => Self::OtherHome,
        }
    }

    /// The service's state, asking the service manager whether it has it loaded only when it is this
    /// home's.
    fn state(self, loaded: impl FnOnce() -> bool) -> ServiceState {
        match self {
            Self::Absent => ServiceState::NotInstalled,
            Self::ThisHome => ServiceState::Installed { loaded: loaded() },
            Self::OtherHome => ServiceState::OtherHome,
        }
    }
}

/// Whether a service that records `recorded` as its `HOTSWAP_HOME`, or none, runs the daemon of the home
/// moved to `moved_to`, or of the default home when neither is set. Paths compare by their components,
/// so a trailing slash doesn't matter.
fn same_home(recorded: Option<&str>, moved_to: Option<&Path>) -> bool {
    match (recorded, moved_to) {
        (None, None) => true,
        // The service files hold text, so the home is compared as the text they would hold.
        (Some(recorded), Some(moved_to)) => Path::new(recorded) == Path::new(&*moved_to.to_string_lossy()),
        _ => false,
    }
}

fn write_file(path: &Path, contents: &str) -> Result<(), PortError> {
    if let Some(folder) = path.parent() {
        files::create_private_dir(folder).map_err(io_error("create the service's folder"))?;
    }
    files::write_atomic(path, contents.as_bytes(), Owner::Private).map_err(io_error("write the service's file"))
}

/// What a command that stops or removes the service came to. A failure counts as done only when the
/// service manager answers that it has no such service; any other failure stands, so the caller keeps the
/// service's file and the next `uninstall` tries again. A lookup that fails some other way, such as when
/// it is refused, says nothing about whether the service is there.
fn unless_gone(result: Result<(), PortError>, confirmed_gone: impl FnOnce() -> bool) -> Result<(), PortError> {
    match result {
        Err(_) if confirmed_gone() => Ok(()),
        result => result,
    }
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

/// Reverses `xml_escape`. `&amp;` goes last, so an escaped entity such as `&amp;lt;` stays `&lt;`.
fn xml_unescape(text: &str) -> String {
    [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&apos;", "'"),
        ("&amp;", "&"),
    ]
    .into_iter()
    .fold(text.to_owned(), |text, (entity, c)| text.replace(entity, c))
}

/// The environment and spec every backend's tests start from.
#[cfg(test)]
mod testing {
    use std::path::{Path, PathBuf};

    use super::{Installation, ServiceSpec};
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
            pathext: None,
        }
    }

    pub(super) fn with_path(env: Env, path: &str) -> Env {
        Env {
            path: Some(path.into()),
            ..env
        }
    }

    /// Which home installed the service, which home asks about it, and whose service it then is: each
    /// pair of the default home and a moved one.
    pub(super) const HOMES: [(bool, bool, Installation); 4] = [
        (false, false, Installation::ThisHome),
        (true, true, Installation::ThisHome),
        (false, true, Installation::OtherHome),
        (true, false, Installation::OtherHome),
    ];

    /// `env(moved, ..)` with its home folder at `home`, where the service's file goes.
    pub(super) fn env_at(home: &Path, moved: bool) -> Env {
        Env {
            home: home.to_owned(),
            ..env(moved, "/Users/u/.codex")
        }
    }

    /// Runs a backend test with a PATH containing only its temporary stand-ins.
    #[cfg(unix)]
    pub(super) fn with_fake_commands(scripts: &[(&str, &str)], check: impl FnOnce(&Path)) {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        const FAKE_HOME: &str = "HOTSWAP_SERVICE_TEST_HOME";
        let script = |body: &str| format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/calls\"\n{body}\n");
        if let Some(home) = std::env::var_os(FAKE_HOME) {
            assert_eq!(std::env::var_os("PATH").as_ref(), Some(&home));
            assert_eq!(std::env::var_os("HOME").as_ref(), Some(&home));
            let home = Path::new(&home);
            for (name, body) in scripts {
                assert_eq!(fs::read_to_string(home.join(name)).unwrap(), script(body));
            }
            check(home);
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in scripts {
            let stub = dir.path().join(name);
            fs::write(&stub, script(body)).unwrap();
            fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let thread = std::thread::current();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", thread.name().unwrap(), "--include-ignored", "--nocapture"])
            .env_clear()
            .env(FAKE_HOME, dir.path())
            .env("HOME", dir.path())
            .env("PATH", dir.path())
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        assert!(dir.path().join("calls").exists(), "the child never called a stub");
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

    #[test]
    fn a_service_is_this_homes_when_it_records_the_same_hotswap_home_or_neither_records_one() {
        let moved = Path::new("/tmp/hs");
        assert!(same_home(None, None));
        assert!(same_home(Some("/tmp/hs"), Some(moved)));
        assert!(same_home(Some("/tmp/hs/"), Some(moved)));
        assert!(!same_home(Some("/tmp/hs"), None));
        assert!(!same_home(None, Some(moved)));
        assert!(!same_home(Some("/tmp/other"), Some(moved)));
    }

    #[test]
    fn a_missing_file_is_no_service_and_only_this_homes_is_asked_whether_it_is_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("service");
        assert_eq!(Installation::read(&file, None, |_| None), Installation::Absent);
        std::fs::write(&file, "").unwrap();
        assert_eq!(Installation::read(&file, None, |_| None), Installation::ThisHome);
        assert_eq!(
            Installation::read(&file, Some(Path::new("/tmp/hs")), |_| None),
            Installation::OtherHome
        );
        let unasked = || panic!("asked the service manager about another home's service");
        assert_eq!(Installation::OtherHome.state(unasked), ServiceState::OtherHome);
        assert_eq!(Installation::Absent.state(unasked), ServiceState::NotInstalled);
        assert_eq!(
            Installation::ThisHome.state(|| true),
            ServiceState::Installed { loaded: true }
        );
    }

    #[test]
    fn a_failed_removal_counts_as_done_only_when_the_service_manager_confirms_it_has_no_such_service() {
        let failed = || Err(PortError::new("launchctl failed (exit status: 5): Input/output error"));
        let unasked = || panic!("asked whether a service that was removed is still there");
        assert_eq!(unless_gone(Ok(()), unasked), Ok(()));
        assert_eq!(unless_gone(failed(), || true), Ok(()));
        assert_eq!(
            unless_gone(failed(), || false),
            Err(PortError::new("launchctl failed (exit status: 5): Input/output error"))
        );
    }

    #[test]
    fn escaped_xml_reads_back_as_the_text_it_escaped() {
        let text = "/a & b/<c>/\"d\"/it's/&lt;";
        assert_eq!(xml_unescape(&xml_escape(text)), text);
    }
}
