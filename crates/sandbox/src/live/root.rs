//! A sandbox's root folder: where everything in it lives, the environment every process in it gets, and
//! the background processes it started.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use hotswap_core::paths::{CODEX_FOLDER, CODEX_HOME_VAR, HOTSWAP_HOME_VAR, LOG_FILE, PATH_VAR, SOCKET_FILE};

use super::{SandboxError, io_error};
use crate::logins::AppHomes;

/// The variable that names the sandbox a stand-in runs in.
pub const ROOT_VAR: &str = "HOTSWAP_SANDBOX";
/// The variable that names the home folder.
pub(super) const HOME_VAR: &str = "HOME";
/// The sandbox's temporary folder, which `TMPDIR` names.
pub(super) const TMP_FOLDER: &str = "tmp";
/// The login name inside the sandbox, which names Claude Code's password-store item.
const USER: &str = "sandbox";
/// Marks a folder as a sandbox, so nothing else is ever stopped or removed.
const MARKER: &str = "sandbox.json";
/// A Unix socket's path must fit in about 104 bytes.
const SOCKET_PATH_LIMIT: usize = 100;

#[derive(Debug, Clone)]
pub struct Root(PathBuf);

impl Root {
    /// Creates a new sandbox folder at `dir`, or under `/tmp` with a short random name, since the
    /// daemon's socket lives inside it.
    pub fn create(dir: Option<PathBuf>) -> Result<Self, SandboxError> {
        let root = match dir {
            Some(dir) => {
                fs::create_dir(&dir).map_err(io_error(format!("create {}", dir.display())))?;
                dir
            }
            None => new_tmp_folder()?,
        };
        let root = Self(fs::canonicalize(&root).map_err(io_error("find the sandbox folder"))?);
        if root.socket().as_os_str().len() > SOCKET_PATH_LIMIT {
            let _ = fs::remove_dir(root.path());
            return Err(SandboxError::Usage(format!(
                "{} is too long a path for the daemon's socket; pick a shorter --dir",
                root.path().display()
            )));
        }
        fs::write(root.path().join(MARKER), b"{}\n").map_err(io_error("mark the sandbox folder"))?;
        Ok(root)
    }

    /// The sandbox that `dir`, else `$HOTSWAP_SANDBOX`, else the last `sandbox up` names.
    pub fn find(dir: Option<PathBuf>) -> Result<Self, SandboxError> {
        let named = dir
            .or_else(|| {
                std::env::var_os(ROOT_VAR)
                    .filter(|dir| !dir.is_empty())
                    .map(PathBuf::from)
            })
            .or_else(|| {
                fs::read_to_string(pointer())
                    .ok()
                    .map(|text| PathBuf::from(text.trim()))
            })
            .ok_or_else(|| SandboxError::Usage("no sandbox is up; start one with sandbox up".into()))?;
        Self::existing(&named)
    }

    /// The sandbox at `dir`, which must have been made by `sandbox up`. Its path is resolved as the
    /// sandbox's processes name it.
    pub fn existing(dir: &Path) -> Result<Self, SandboxError> {
        match fs::canonicalize(dir) {
            Ok(dir) if dir.join(MARKER).is_file() => Ok(Self(dir)),
            _ => Err(SandboxError::Usage(format!("{} is not a sandbox", dir.display()))),
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Records this sandbox as the one later commands use.
    pub fn point_here(&self) -> Result<(), SandboxError> {
        fs::write(pointer(), self.path().as_os_str().as_encoded_bytes()).map_err(io_error("record the sandbox"))
    }

    /// Forgets this sandbox as the current one, if it is.
    pub fn unpoint(&self) {
        if fs::read_to_string(pointer()).is_ok_and(|text| Path::new(text.trim()) == self.path()) {
            let _ = fs::remove_file(pointer());
        }
    }

    /// Removes the whole folder. Only a sandbox's own folder gets here.
    pub fn remove(self) -> Result<(), SandboxError> {
        fs::remove_dir_all(&self.0).map_err(io_error("remove the sandbox folder"))
    }

    pub fn home(&self) -> PathBuf {
        self.0.join("home")
    }

    pub fn hotswap_home(&self) -> PathBuf {
        self.0.join("hs")
    }

    pub fn codex_home(&self) -> PathBuf {
        self.home().join(CODEX_FOLDER)
    }

    /// The stand-ins: `claude`, `codex`, and a guarded `hotswap`.
    pub fn bin(&self) -> PathBuf {
        self.0.join("bin")
    }

    /// The link to the built binary that the sandbox runs hotswap by, where the install script would put it;
    /// `install`, run by it, names it in the hooks.
    pub fn installed_hotswap(&self) -> PathBuf {
        self.home().join(".local/bin/hotswap")
    }

    /// Where the app paths point. Only the desktop app's stand-in bundle is there, on macOS.
    pub fn apps(&self) -> PathBuf {
        self.0.join("apps")
    }

    pub fn socket(&self) -> PathBuf {
        self.hotswap_home().join(SOCKET_FILE)
    }

    pub fn log(&self) -> PathBuf {
        self.hotswap_home().join(LOG_FILE)
    }

    /// The fake services' accounts.
    pub fn accounts(&self) -> PathBuf {
        self.0.join("services.json")
    }

    /// The fake services' URL, written once they listen.
    pub fn services_url(&self) -> PathBuf {
        self.0.join("services.url")
    }

    /// The account the stand-ins' sign-in commands sign in to.
    pub fn login_as(&self) -> PathBuf {
        self.0.join("login-as")
    }

    /// What the stand-in `codex` was asked to do, one line per run.
    pub fn codex_calls(&self) -> PathBuf {
        self.0.join("codex-calls.log")
    }

    /// The `oauth:` entries the desktop app wrote when it signed in to each account, by handle.
    pub fn desktop_logins(&self) -> PathBuf {
        self.0.join("desktop-logins")
    }

    /// The socket the stand-in Codex daemon names on its command line.
    pub fn codex_daemon_socket(&self) -> PathBuf {
        self.0.join("codex-daemon.sock")
    }

    pub fn sessions(&self) -> PathBuf {
        self.0.join("sessions")
    }

    /// The working folder of every fake session.
    pub fn work(&self) -> PathBuf {
        self.0.join("work")
    }

    /// Where the background processes' ids are kept.
    pub fn pids(&self) -> PathBuf {
        self.0.join("pids")
    }

    pub fn app_homes(&self) -> AppHomes {
        AppHomes {
            home: self.home(),
            hotswap_home: self.hotswap_home(),
            codex_home: self.codex_home(),
            user: USER.into(),
        }
    }

    /// The environment of every process in the sandbox, and nothing else from this one.
    pub fn env(&self) -> Vec<(&'static str, OsString)> {
        let mut path = self.bin().into_os_string();
        path.push(":/usr/bin:/bin");
        vec![
            (HOME_VAR, self.home().into()),
            (HOTSWAP_HOME_VAR, self.hotswap_home().into()),
            (CODEX_HOME_VAR, self.codex_home().into()),
            ("TMPDIR", self.0.join(TMP_FOLDER).into()),
            ("USER", USER.into()),
            ("LOGNAME", USER.into()),
            (PATH_VAR, path),
            (ROOT_VAR, self.0.clone().into()),
        ]
    }

    /// `program` with the sandbox's environment only.
    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        command.env_clear().envs(self.env());
        command
    }

    /// The pid recorded under `name`.
    pub fn pid(&self, name: &str) -> Option<u32> {
        fs::read_to_string(self.pids().join(name)).ok()?.trim().parse().ok()
    }

    pub fn record_pid(&self, name: &str, pid: u32) -> Result<(), SandboxError> {
        fs::create_dir_all(self.pids()).map_err(io_error("record a process"))?;
        fs::write(self.pids().join(name), pid.to_string()).map_err(io_error("record a process"))
    }

    /// Stops the process recorded under `name`, if it still runs and is this sandbox's own.
    pub fn stop(&self, name: &str) {
        if let Some(pid) = self.pid(name) {
            stop_process(pid, self.path());
        }
        let _ = fs::remove_file(self.pids().join(name));
    }

    /// Stops every recorded process.
    pub fn stop_all(&self) {
        for entry in fs::read_dir(self.pids()).into_iter().flatten().flatten() {
            if let Some(name) = entry.file_name().to_str() {
                self.stop(name);
            }
        }
    }
}

/// Where `sandbox up` records the sandbox it started, for later commands.
fn pointer() -> PathBuf {
    std::env::temp_dir().join("hotswap-sandbox")
}

/// How many names a new sandbox folder tries before it gives up.
const FOLDER_NAME_TRIES: u32 = 100;
/// The random part of a sandbox folder's name: six hex digits.
const FOLDER_NAME_BITS: u32 = 0xff_ffff;
/// How long a sandbox process gets to stop on its own before it is killed, and how often it is checked.
const STOP_WAIT: Duration = Duration::from_secs(3);
const STOP_POLL: Duration = Duration::from_millis(20);

fn new_tmp_folder() -> Result<PathBuf, SandboxError> {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos())
        ^ std::process::id();
    for attempt in 0..FOLDER_NAME_TRIES {
        let dir = PathBuf::from(format!("/tmp/hs-{:06x}", seed.wrapping_add(attempt) & FOLDER_NAME_BITS));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error("create the sandbox folder")(error)),
        }
    }
    Err(SandboxError::Failed("couldn't find a free folder name in /tmp".into()))
}

/// The process's state and command line, or `None` when it is gone. A zombie counts as gone.
fn process(pid: u32) -> Option<String> {
    let output = Command::new("ps")
        .args(["-o", "stat=,command=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!line.is_empty() && !line.starts_with('Z')).then_some(line)
}

/// Whether the process runs and its command line names the sandbox, so a reused pid is never touched.
pub fn runs_in(pid: u32, root: &Path) -> bool {
    process(pid).is_some_and(|line| line.contains(&*root.to_string_lossy()))
}

/// Asks the sandbox's process to stop, then makes it.
fn stop_process(pid: u32, root: &Path) {
    if !runs_in(pid, root) {
        return;
    }
    let signal = |name: &str| {
        let _ = Command::new("kill").args([name, &pid.to_string()]).status();
    };
    signal("-TERM");
    let deadline = Instant::now() + STOP_WAIT;
    while process(pid).is_some() {
        if Instant::now() > deadline {
            signal("-KILL");
            return;
        }
        thread::sleep(STOP_POLL);
    }
}
