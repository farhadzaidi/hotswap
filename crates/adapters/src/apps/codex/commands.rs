//! The Codex app's control: which `codex` command to run, restarting Codex's daemon, continuing a
//! thread, and the command a person signs in with.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hotswap_core::paths::{CODEX_HOME_VAR, CODEX_PROGRAM};
use hotswap_engine::ports::PortError;
use sysinfo::{ProcessRefreshKind, UpdateKind};

use crate::apps::AppProgram;
use crate::apps::bundle::Bundle;
use crate::io_error;
use crate::system::processes;

/// The CLI inside the Codex app.
const BUNDLED_CLI: &str = "Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex";

/// The subcommand that runs Codex's server, which its daemon is.
const APP_SERVER: &str = "app-server";
/// The server's flag for where it listens, as `--listen <address>` or `--listen=<address>`.
const LISTEN: &str = "--listen";
/// The scheme of a Unix socket's address.
const UNIX_SOCKET: &str = "unix://";

/// Where the app is when the settings don't say. Only the macOS app's place is known so far, and the app
/// isn't made for Linux.
pub(crate) fn default_app() -> Option<PathBuf> {
    cfg!(target_os = "macos").then(|| PathBuf::from("/Applications/ChatGPT.app"))
}

/// The app's bundle, and the `codex` commands for its daemon and threads.
pub(crate) struct CodexApp {
    bundle: Bundle,
    cli: Cli,
}

impl CodexApp {
    pub(crate) fn new(bundle: Option<PathBuf>, cli: Cli) -> Self {
        Self {
            bundle: Bundle::new(bundle),
            cli,
        }
    }
}

impl AppProgram for CodexApp {
    fn bundle(&self) -> &Bundle {
        &self.bundle
    }

    fn restart_daemon(&self) -> Result<(), PortError> {
        if codex_daemon_runs()? {
            self.cli.run(&[APP_SERVER, "daemon", "restart"])
        } else {
            Ok(())
        }
    }

    fn continue_thread(&self, thread: &str, message: &str) -> Result<(), PortError> {
        self.cli
            .run(&["queue", "--thread", thread, "--message", message, "--resume"])
    }

    fn sign_in_command(&self) -> Result<PathBuf, PortError> {
        Ok(self.cli.program())
    }
}

/// The `codex` commands to try, in order: the configured one, the one on `PATH`, and the one inside the
/// Codex app.
pub(crate) struct Cli {
    candidates: Vec<PathBuf>,
    codex_home: PathBuf,
    /// The daemon's `PATH`, which the service carries from install time.
    path: Option<OsString>,
}

/// The `codex` commands to try, in order.
pub(crate) fn candidates(configured: Option<&Path>, codex_app: Option<&Path>) -> Vec<PathBuf> {
    configured
        .map(Path::to_owned)
        .into_iter()
        .chain([PathBuf::from(CODEX_PROGRAM)])
        .chain(codex_app.map(|app| app.join(BUNDLED_CLI)))
        .collect()
}

impl Cli {
    pub(crate) fn new(
        configured: Option<&Path>,
        codex_app: Option<&Path>,
        codex_home: &Path,
        path: Option<OsString>,
    ) -> Self {
        Self {
            candidates: candidates(configured, codex_app),
            codex_home: codex_home.to_owned(),
            path,
        }
    }

    /// The first candidate that is there, with a bare name found on `PATH`. When none is, the bare name,
    /// for whoever runs it to find on a `PATH` of its own.
    fn program(&self) -> PathBuf {
        self.candidates
            .iter()
            .find_map(|candidate| self.locate(candidate))
            .unwrap_or_else(|| PathBuf::from(CODEX_PROGRAM))
    }

    /// Where the candidate is: itself when it is a path, or the first match on `PATH` for a bare name.
    fn locate(&self, candidate: &Path) -> Option<PathBuf> {
        let bare = !candidate.is_absolute() && candidate.components().count() == 1;
        if !bare {
            return is_program(candidate).then(|| candidate.to_owned());
        }
        std::env::split_paths(self.path.as_ref()?)
            .map(|folder| folder.join(candidate).with_extension(std::env::consts::EXE_EXTENSION))
            .find(|path| is_program(path))
    }

    /// Runs `codex <args>` with the first candidate that starts, for the same `CODEX_HOME` hotswap
    /// manages.
    fn run(&self, args: &[&str]) -> Result<(), PortError> {
        let command = args.first().copied().unwrap_or_default();
        for candidate in &self.candidates {
            let output = Command::new(candidate)
                .args(args)
                .env(CODEX_HOME_VAR, &self.codex_home)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output();
            match output {
                Ok(output) if output.status.success() => return Ok(()),
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let reason = stderr.lines().last().unwrap_or_default().trim();
                    return Err(PortError::new(format!(
                        "`codex {command}` failed ({}): {reason}",
                        output.status
                    )));
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                    ) => {}
                Err(error) => return Err(io_error("run codex")(error)),
            }
        }
        Err(PortError::new("couldn't find a working codex command"))
    }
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

/// Whether Codex's background daemon runs.
fn codex_daemon_runs() -> Result<bool, PortError> {
    processes::any(ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always), |process| {
        let args: Vec<String> = process
            .cmd()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        is_codex_daemon(&args)
    })
}

/// Codex's daemon is an `app-server` that listens on a Unix socket and runs as the managed daemon, with
/// any other flags among those.
fn is_codex_daemon(args: &[String]) -> bool {
    let Some(start) = args.iter().position(|arg| arg == APP_SERVER) else {
        return false;
    };
    let rest = &args[start + 1..];
    let on_socket = rest
        .windows(2)
        .any(|pair| pair[0] == LISTEN && pair[1].starts_with(UNIX_SOCKET))
        || rest.iter().any(|arg| {
            arg.strip_prefix(LISTEN)
                .and_then(|value| value.strip_prefix('='))
                .is_some_and(|address| address.starts_with(UNIX_SOCKET))
        });
    on_socket && rest.iter().any(|arg| arg == "--managed-daemon")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn the_codex_daemon_is_recognized_by_its_command_line() {
        for line in [
            "/usr/local/bin/codex app-server --listen unix:///tmp/codex.sock --managed-daemon",
            "codex app-server --verbose --managed-daemon --log x --listen unix:///s",
            "codex app-server --listen=unix:///s --managed-daemon",
        ] {
            assert!(is_codex_daemon(&args(line)), "{line}");
        }
    }

    #[test]
    fn other_codex_processes_are_not_the_daemon() {
        for line in [
            "codex app-server --listen unix:///s",
            "codex app-server --listen stdio:// --managed-daemon",
            "codex exec --managed-daemon --listen unix:///s",
            "codex",
        ] {
            assert!(!is_codex_daemon(&args(line)), "{line}");
        }
    }

    #[test]
    fn the_configured_codex_comes_first_and_the_bundled_one_last() {
        let cli = Cli::new(
            Some(Path::new("/opt/codex")),
            Some(Path::new("/Apps/C.app")),
            Path::new("/h"),
            None,
        );
        assert_eq!(
            cli.candidates,
            [
                PathBuf::from("/opt/codex"),
                PathBuf::from("codex"),
                PathBuf::from("/Apps/C.app").join(BUNDLED_CLI)
            ]
        );
    }

    /// A program named `name` in `folder`, which may be run.
    fn program_in(folder: &Path, name: &str) -> PathBuf {
        let path = folder.join(name).with_extension(std::env::consts::EXE_EXTENSION);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    #[test]
    fn the_sign_in_program_is_the_first_codex_that_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let on_path = dir.path().join("bin");
        std::fs::create_dir(&on_path).unwrap();
        let found = program_in(&on_path, "codex");
        let path = Some(std::env::join_paths([dir.path().join("empty"), on_path]).unwrap());
        let configured = program_in(dir.path(), "configured");
        let missing = dir.path().join("missing");

        let cli = |configured: &Path, path: Option<OsString>| Cli::new(Some(configured), None, Path::new("/h"), path);
        assert_eq!(cli(&configured, path.clone()).program(), configured);
        assert_eq!(cli(&missing, path).program(), found);
        assert_eq!(cli(&missing, None).program(), PathBuf::from("codex"));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_may_not_be_run_is_not_the_sign_in_program() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("codex");
        std::fs::write(&plain, "").unwrap();
        let cli = Cli::new(Some(&plain), None, Path::new("/h"), None);
        assert_eq!(cli.program(), PathBuf::from("codex"));
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_candidate_is_skipped_for_the_next_one() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-codex");
        let seen = dir.path().join("seen");
        fs::write(
            &script,
            format!("#!/bin/sh\necho \"$CODEX_HOME $*\" > '{}'\n", seen.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let cli = Cli {
            candidates: vec![dir.path().join("missing"), script],
            codex_home: PathBuf::from("/codex-home"),
            path: None,
        };
        cli.run(&["queue", "--thread", "t1"]).unwrap();
        assert_eq!(fs::read_to_string(seen).unwrap(), "/codex-home queue --thread t1\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_codex_reports_its_last_error_line() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-codex");
        fs::write(&script, "#!/bin/sh\necho 'no such thread' >&2\nexit 3\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let cli = Cli {
            candidates: vec![script],
            codex_home: PathBuf::from("/h"),
            path: None,
        };
        let error = cli.run(&["queue"]).unwrap_err().to_string();
        assert!(error.starts_with("`codex queue` failed"), "{error}");
        assert!(error.ends_with("no such thread"), "{error}");
    }
}
