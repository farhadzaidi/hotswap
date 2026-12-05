//! Other processes: their command name, command line, terminal, and starting environment, and signals
//! that end them.

use hotswap_engine::ports::{Launch, PortError, ProcessInfo, Processes, Signal};
use jiff::Timestamp;
use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

use crate::blocking;

pub struct OsProcesses;

impl Processes for OsProcesses {
    async fn info(&self, pid: u32) -> Result<Option<ProcessInfo>, PortError> {
        blocking(move || {
            let Some((command, parent)) = one(pid, ProcessRefreshKind::nothing(), |process| {
                let command = command_name(&process.name().to_string_lossy()).to_owned();
                (command, process.parent().map(Pid::as_u32))
            })?
            else {
                return Ok(None);
            };
            Ok(Some(ProcessInfo {
                command,
                tty: tty(pid)?,
                parent,
            }))
        })
        .await
    }

    async fn starting_env_var(&self, pid: u32, name: &str) -> Result<Option<String>, PortError> {
        let name = name.to_owned();
        blocking(move || {
            let kind = ProcessRefreshKind::nothing().with_environ(UpdateKind::Always);
            Ok(one(pid, kind, |process| env_var(process, &name))?.flatten())
        })
        .await
    }

    async fn launch(&self, pid: u32) -> Result<Option<Launch>, PortError> {
        blocking(move || {
            let kind = ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always);
            let Some((command_line, started)) = one(pid, kind, |process| {
                let command_line = process
                    .cmd()
                    .iter()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect();
                (command_line, process.start_time())
            })?
            else {
                return Ok(None);
            };
            let started_at = i64::try_from(started)
                .ok()
                .and_then(|seconds| Timestamp::from_second(seconds).ok())
                .ok_or_else(|| PortError::new(format!("process {pid} has no start time")))?;
            Ok(Some(Launch {
                command_line,
                started_at,
            }))
        })
        .await
    }

    async fn find(&self, program: &str, args: &[String]) -> Result<Vec<u32>, PortError> {
        let (program, args) = (program.to_owned(), args.to_vec());
        blocking(move || {
            let mut system = system()?;
            let kind = ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always);
            system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
            Ok(system
                .processes()
                .iter()
                .filter(|(_, process)| {
                    process.status() != ProcessStatus::Zombie
                        && command_name(&process.name().to_string_lossy()) == program
                        && process.cmd().get(1..).is_some_and(|given| {
                            given.len() >= args.len()
                                && given
                                    .iter()
                                    .zip(&args)
                                    .all(|(given, wanted)| given.to_string_lossy() == **wanted)
                        })
                })
                .map(|(pid, _)| pid.as_u32())
                .collect())
        })
        .await
    }

    async fn signal(&self, pid: u32, signal: Signal) -> Result<(), PortError> {
        blocking(move || {
            let signal = match signal {
                Signal::Terminate => sysinfo::Signal::Term,
                Signal::Kill => sysinfo::Signal::Kill,
            };
            let sent = one(pid, ProcessRefreshKind::nothing(), |process| process.kill_with(signal))?;
            match sent {
                // Gone already, or exited between the lookup and the signal.
                None | Some(Some(true)) => Ok(()),
                Some(Some(false)) => Err(PortError::new(format!("couldn't signal process {pid}"))),
                Some(None) => Err(PortError::new("this OS can't send that signal")),
            }
        })
        .await
    }
}

/// Whether any process matches.
pub(crate) fn any(kind: ProcessRefreshKind, matches: impl Fn(&Process) -> bool) -> Result<bool, PortError> {
    let mut system = system()?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    Ok(system.processes().values().any(matches))
}

/// What `read` finds in the process, or `None` when it doesn't exist. A zombie, which has exited but
/// waits for its parent to collect it, counts as gone: Linux still lists it under its old name, so
/// hotswap would otherwise wait on a process that already stopped.
fn one<T>(pid: u32, kind: ProcessRefreshKind, read: impl FnOnce(&Process) -> T) -> Result<Option<T>, PortError> {
    let pid = Pid::from_u32(pid);
    let mut system = system()?;
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, kind);
    Ok(system
        .process(pid)
        .filter(|process| process.status() != ProcessStatus::Zombie)
        .map(read))
}

fn system() -> Result<System, PortError> {
    System::new().map_err(|error| PortError::new(format!("couldn't list processes: {error}")))
}

/// The command's name as Unix names it: Windows names a process by its file, `claude.exe`.
fn command_name(name: &str) -> &str {
    const EXE: &str = ".exe";
    if cfg!(windows) {
        let length = name.len().saturating_sub(EXE.len());
        if name
            .get(length..)
            .is_some_and(|extension| extension.eq_ignore_ascii_case(EXE))
        {
            return &name[..length];
        }
    }
    name
}

/// The variable's value. Windows matches variable names without regard to case.
fn env_var(process: &Process, name: &str) -> Option<String> {
    process.environ().iter().find_map(|entry| {
        let (key, value) = entry.to_str()?.split_once('=')?;
        let same = if cfg!(windows) {
            key.eq_ignore_ascii_case(name)
        } else {
            key == name
        };
        same.then(|| value.to_owned())
    })
}

/// The process's terminal device, which `ps` knows and sysinfo doesn't.
#[cfg(unix)]
fn tty(pid: u32) -> Result<Option<String>, PortError> {
    let output = std::process::Command::new("ps")
        .args(["-o", "tty=", "-p", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(crate::io_error("run ps"))?;
    // `ps` fails when the process has just exited, which leaves it without a terminal.
    Ok(tty_device(&String::from_utf8_lossy(&output.stdout)))
}

/// Windows has no terminal devices; a terminal there goes by its shell's pid instead.
#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "it matches the Unix version, which can fail")]
fn tty(_pid: u32) -> Result<Option<String>, PortError> {
    Ok(None)
}

/// The device path for what `ps` prints: `ttys003` on macOS, `pts/3` on Linux, `?` or `??` for none.
#[cfg_attr(not(unix), allow(dead_code))]
fn tty_device(ps: &str) -> Option<String> {
    let name = ps.trim();
    (!name.is_empty() && !name.starts_with('?')).then(|| format!("/dev/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tty_name_becomes_its_device_path() {
        assert_eq!(tty_device("ttys003\n"), Some("/dev/ttys003".into()));
        assert_eq!(tty_device("pts/3"), Some("/dev/pts/3".into()));
        assert_eq!(tty_device("??\n"), None);
        assert_eq!(tty_device("?"), None);
        assert_eq!(tty_device(""), None);
    }

    #[tokio::test]
    async fn this_process_is_found_with_its_starting_environment() {
        let pid = std::process::id();
        let info = OsProcesses.info(pid).await.unwrap().unwrap();
        assert_ne!(info.command, "");
        // Every test process starts with a PATH; reading it touches nothing.
        assert!(OsProcesses.starting_env_var(pid, "PATH").await.unwrap().is_some());
        assert_eq!(
            OsProcesses
                .starting_env_var(pid, "HOTSWAP_SURELY_UNSET_VAR")
                .await
                .unwrap(),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_command_is_named_without_its_exe() {
        assert_eq!(command_name("claude.exe"), "claude");
        assert_eq!(command_name("claude.EXE"), "claude");
        assert_eq!(command_name("node"), "node");
        assert_eq!(command_name(".exe"), "");
    }

    #[tokio::test]
    async fn a_process_that_does_not_exist_is_none() {
        assert_eq!(OsProcesses.info(u32::MAX - 1).await.unwrap(), None);
        assert_eq!(OsProcesses.launch(u32::MAX - 1).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_running_process_reads_as_the_same_launch_each_time() {
        let pid = std::process::id();
        let launch = OsProcesses.launch(pid).await.unwrap().unwrap();
        assert!(launch.command_line.first().is_some_and(|program| !program.is_empty()));
        assert!(launch.started_at <= Timestamp::now());
        assert_eq!(OsProcesses.launch(pid).await.unwrap(), Some(launch));
    }
}
