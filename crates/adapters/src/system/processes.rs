//! Other processes: whether any process matches, and the environment a process started with.

use hotswap_engine::ports::{PortError, Processes};
use sysinfo::{
    Pid, Process, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind, get_current_pid,
};

use crate::blocking;

pub struct OsProcesses;

impl Processes for OsProcesses {
    async fn starting_env_var(&self, pid: u32, name: &str) -> Result<Option<String>, PortError> {
        let name = name.to_owned();
        blocking(move || {
            let pid = Pid::from_u32(pid);
            let mut system = system()?;
            let kind = ProcessRefreshKind::nothing().with_environ(UpdateKind::Always);
            system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, kind);
            Ok(system
                .process(pid)
                // A zombie has exited and waits for its parent to collect it, so it counts as gone, though
                // Linux still lists it.
                .filter(|process| process.status() != ProcessStatus::Zombie)
                .and_then(|process| env_var(process, &name)))
        })
        .await
    }

    async fn any_running(&self, matches: fn(&[String]) -> bool) -> Result<bool, PortError> {
        blocking(move || {
            any(ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always), |process| {
                matches(&command_line(process))
            })
        })
        .await
    }
}

/// The process's command line, its program first.
pub(crate) fn command_line(process: &Process) -> Vec<String> {
    process
        .cmd()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

/// Whether any process matches.
pub(crate) fn any(kind: ProcessRefreshKind, matches: impl Fn(&Process) -> bool) -> Result<bool, PortError> {
    Ok(!matching(kind, matches)?.is_empty())
}

/// The IDs of this user's processes that match. Another user's apps and Codex daemon hold that user's logins,
/// so they are never this user's to quit, restart, or count.
pub(crate) fn matching(kind: ProcessRefreshKind, matches: impl Fn(&Process) -> bool) -> Result<Vec<u32>, PortError> {
    let mut system = system()?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind.with_user(UpdateKind::Always));
    let me = get_current_pid()
        .ok()
        .and_then(|pid| system.process(pid)?.user_id().cloned())
        .ok_or_else(|| PortError::new("couldn't tell which user this process runs as"))?;
    Ok(system
        .processes()
        .iter()
        .filter(|(_, process)| process.user_id() == Some(&me) && matches(process))
        .map(|(pid, _)| pid.as_u32())
        .collect())
}

fn system() -> Result<System, PortError> {
    System::new().map_err(|error| PortError::new(format!("couldn't list processes: {error}")))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Set for the quiet process, which the test below reads.
    const QUIET_VAR: &str = "HOTSWAP_TEST_QUIET_PROCESS";

    /// Says it is ready, then waits until its standard input closes: a process whose memory stays still.
    #[test]
    #[ignore = "started by the test below"]
    fn a_quiet_process() {
        use std::io::Read as _;

        if std::env::var_os(QUIET_VAR).is_none() {
            return;
        }
        println!("ready");
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
    }

    #[tokio::test]
    async fn a_process_has_its_starting_environment_and_a_process_that_does_not_exist_has_none() {
        use std::io::BufRead as _;
        use std::process::{Command, Stdio};

        // Another process, waiting: on Windows the environment is read out of the process's memory, which a
        // busy process such as this test runner changes meanwhile.
        let mut quiet = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "system::processes::tests::a_quiet_process",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(QUIET_VAR, "set")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = std::io::BufReader::new(quiet.stdout.take().unwrap()).lines();
        while !lines.next().unwrap().unwrap().ends_with("ready") {}
        let pid = quiet.id();

        let set = OsProcesses.starting_env_var(pid, QUIET_VAR).await.unwrap();
        let unset = OsProcesses
            .starting_env_var(pid, "HOTSWAP_SURELY_UNSET_VAR")
            .await
            .unwrap();
        drop(quiet.stdin.take());
        quiet.wait().unwrap();

        assert_eq!(set.as_deref(), Some("set"));
        assert_eq!(unset, None);
        assert_eq!(OsProcesses.starting_env_var(u32::MAX - 1, "PATH").await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_running_process_is_found_by_its_command_line() {
        // Cargo names the test program after the crate.
        fn this_test(args: &[String]) -> bool {
            args.first().is_some_and(|program| program.contains("hotswap_adapters"))
        }
        fn nothing(args: &[String]) -> bool {
            args.iter().any(|arg| arg == "--surely-no-process-has-this-flag")
        }
        assert!(OsProcesses.any_running(this_test).await.unwrap());
        assert!(!OsProcesses.any_running(nothing).await.unwrap());
    }

    #[test]
    fn this_users_processes_match_and_others_dont() {
        let kind = ProcessRefreshKind::nothing();
        let mine = matching(kind, |_| true).unwrap();
        assert!(mine.contains(&std::process::id()));
        // A container may run everything as one user, so only a machine with another user's processes, such
        // as root's init or launchd, shows them left out.
        let mut system = system().unwrap();
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind.with_user(UpdateKind::Always));
        let me = system
            .process(get_current_pid().unwrap())
            .and_then(Process::user_id)
            .cloned();
        for (pid, process) in system.processes() {
            if process.user_id().is_some() && process.user_id() != me.as_ref() {
                assert!(!mine.contains(&pid.as_u32()), "{pid} is another user's");
            }
        }
    }
}
