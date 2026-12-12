//! Other processes: whether any process matches, and the environment a process started with.

use hotswap_engine::ports::{PortError, Processes};
use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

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
}

/// Whether any process matches.
pub(crate) fn any(kind: ProcessRefreshKind, matches: impl Fn(&Process) -> bool) -> Result<bool, PortError> {
    Ok(!matching(kind, matches)?.is_empty())
}

/// The IDs of the processes that match.
pub(crate) fn matching(kind: ProcessRefreshKind, matches: impl Fn(&Process) -> bool) -> Result<Vec<u32>, PortError> {
    let mut system = system()?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    Ok(system
        .processes()
        .iter()
        .filter(|(_, process)| matches(process))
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

    #[tokio::test]
    async fn this_process_has_its_starting_environment_and_a_process_that_does_not_exist_has_none() {
        let pid = std::process::id();
        // Every test process starts with a PATH; reading it touches nothing.
        assert!(OsProcesses.starting_env_var(pid, "PATH").await.unwrap().is_some());
        assert_eq!(
            OsProcesses
                .starting_env_var(pid, "HOTSWAP_SURELY_UNSET_VAR")
                .await
                .unwrap(),
            None
        );
        assert_eq!(OsProcesses.starting_env_var(u32::MAX - 1, "PATH").await.unwrap(), None);
    }
}
