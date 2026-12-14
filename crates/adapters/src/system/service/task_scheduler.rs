//! Windows: a Task Scheduler task that runs at the user's logon.

use std::path::{Path, PathBuf};

use hotswap_core::paths::HOTSWAP_HOME_VAR;
use hotswap_core::setup::ServiceState;
use hotswap_engine::ports::PortError;

use super::{ARGS, BackgroundService, DESCRIPTION, Installation, ServiceSpec, unless_gone, xml_escape};
use crate::env::{APP_FOLDER, Env};
use crate::files::{self, Owner};
use crate::{command, io_error};

/// The logon task's name, before the user's name. Task names are shared by every user of the machine.
const TASK: &str = "hotswap";

/// The copy of the logon task's definition that marks it as installed.
const TASK_DEFINITION: &str = "logon-task.xml";

/// Where Task Scheduler keeps each task's file, named by the task, under the Windows folder.
const TASKS_FOLDER: &str = r"System32\Tasks";

/// The Windows folder when `SystemRoot` isn't set.
const DEFAULT_SYSTEM_ROOT: &str = r"C:\Windows";

/// A Task Scheduler task that runs the daemon at the user's logon, in the user's own session, where the
/// daemon can reach Credential Manager. A copy of the task's definition under the home folder marks it as
/// installed, as the other OSes' service files do.
///
/// Windows gives the task the user's own environment from the logon, not the installing shell's, so
/// `PATH` and `CODEX_HOME` come from the user's environment variables. A moved `HOTSWAP_HOME` can't be
/// carried, so it is refused, and the task is always the default home's.
pub struct TaskScheduler {
    definition: PathBuf,
    name: String,
    user: Option<String>,
    /// This home's `HOTSWAP_HOME`. A moved home never has the task.
    moved_to: Option<PathBuf>,
    /// Where Task Scheduler keeps the tasks' files.
    tasks_folder: PathBuf,
}

impl TaskScheduler {
    pub fn new(env: &Env) -> Self {
        let user = env.user.clone();
        Self {
            definition: env
                .home
                .join("AppData")
                .join("Local")
                .join(APP_FOLDER)
                .join(TASK_DEFINITION),
            name: task_name(user.as_deref()),
            user,
            moved_to: env.folders.moved_to.clone(),
            tasks_folder: Path::new(&std::env::var_os("SystemRoot").unwrap_or_else(|| DEFAULT_SYSTEM_ROOT.into()))
                .join(TASKS_FOLDER),
        }
    }

    /// Whether Task Scheduler has no file for the task. `schtasks` fails the same way for a missing task
    /// and a refusal, and says which only in the display language; a missing file reads the same in every
    /// language. A user can't list the tasks' folder, but can look up a task of their own in it.
    fn task_file_is_missing(&self) -> bool {
        std::fs::symlink_metadata(self.tasks_folder.join(&self.name))
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    }

    fn installation(&self) -> Installation {
        // The task records no variables, so it reads as the default home's.
        Installation::read(&self.definition, self.moved_to.as_deref(), |_| None)
    }
}

impl BackgroundService for TaskScheduler {
    fn is_installed(&self) -> bool {
        self.installation() == Installation::ThisHome
    }

    fn status(&self) -> ServiceState {
        self.installation()
            .state(|| schtasks(&["/query", "/tn", &self.name]).is_ok())
    }

    fn install(&self, spec: &ServiceSpec) -> Result<(), PortError> {
        if spec.env.iter().any(|(name, _)| *name == HOTSWAP_HOME_VAR) {
            return Err(PortError::new(
                "a logon task can't carry HOTSWAP_HOME; install with --no-service",
            ));
        }
        let user = self
            .user
            .as_deref()
            .ok_or_else(|| PortError::new("couldn't tell which user the logon task is for"))?;
        if let Some(folder) = self.definition.parent() {
            files::create_private_dir(folder).map_err(io_error("create the logon task's folder"))?;
        }
        files::write_atomic(&self.definition, &utf16_file(&task_xml(spec, user)), Owner::Private)
            .map_err(io_error("write the logon task's definition"))?;
        let definition = self.definition.to_string_lossy();
        schtasks(&["/create", "/tn", &self.name, "/xml", &definition, "/f"])?;
        // Ending fails when the task isn't running, which leaves nothing to stop.
        let _ = schtasks(&["/end", "/tn", &self.name]);
        self.start()
    }

    fn uninstall(&self) -> Result<(), PortError> {
        // The task's name is per user, not per home: only the home that installed it may remove it.
        if !self.is_installed() {
            return Ok(());
        }
        // Ending fails when the task isn't running, and a daemon it leaves running is stopped after this.
        let _ = schtasks(&["/end", "/tn", &self.name]);
        unless_gone(schtasks(&["/delete", "/tn", &self.name, "/f"]), || {
            command::output("schtasks", &["/query", "/tn", &self.name]).is_ok_and(|queried| !queried.status.success())
                && self.task_file_is_missing()
        })?;
        files::remove_optional(&self.definition).map_err(io_error("remove the logon task's definition"))
    }

    fn start(&self) -> Result<(), PortError> {
        schtasks(&["/run", "/tn", &self.name])
    }
}

fn schtasks(args: &[&str]) -> Result<(), PortError> {
    command::run("schtasks", args).map(drop)
}

/// The task's name: the service's, with the user's, since every user's tasks share one folder.
fn task_name(user: Option<&str>) -> String {
    match user {
        Some(user) => format!("{TASK}-{user}"),
        None => TASK.to_owned(),
    }
}

/// The logon task's definition. It runs the daemon as the user, in the user's session, at the user's
/// logon only. It also runs on battery and with no time limit. Task Scheduler retries a start that failed
/// a minute later, but doesn't count a daemon that exits with an error as failed.
fn task_xml(spec: &ServiceSpec, user: &str) -> String {
    let user = xml_escape(user);
    let program = xml_escape(&spec.program.display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>{DESCRIPTION}</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>999</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{program}</Command>
      <Arguments>{ARGS}</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

/// Text as Task Scheduler reads a definition file: UTF-16, little-endian, after a byte-order mark, with
/// Windows line endings.
fn utf16_file(text: &str) -> Vec<u8> {
    const BYTE_ORDER_MARK: u16 = 0xfeff;
    let text = text.replace('\n', "\r\n");
    std::iter::once(BYTE_ORDER_MARK)
        .chain(text.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::super::testing::with_fake_commands;
    use std::path::Path;

    use super::super::testing::{env, env_at, spec};
    use super::*;

    #[test]
    fn the_logon_task_runs_the_daemon_as_the_user_at_logon_and_retries_a_failed_start() {
        let spec = ServiceSpec::new(
            PathBuf::from(r"C:\Users\Jo & Co\AppData\Local\Programs\hotswap\hotswap.exe"),
            &env(false, "/Users/u/.codex"),
        );
        let text = task_xml(&spec, "jo<o>");
        for part in [
            "<LogonTrigger>\n      <UserId>jo&lt;o&gt;</UserId>\n    </LogonTrigger>",
            "<UserId>jo&lt;o&gt;</UserId>\n      <LogonType>InteractiveToken</LogonType>\n      <RunLevel>LeastPrivilege</RunLevel>",
            "<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
            "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>",
            "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
            "<RestartOnFailure>\n      <Interval>PT1M</Interval>\n      <Count>999</Count>\n    </RestartOnFailure>",
            "<Command>C:\\Users\\Jo &amp; Co\\AppData\\Local\\Programs\\hotswap\\hotswap.exe</Command>\n      <Arguments>daemon</Arguments>",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
    }

    #[test]
    fn the_task_definition_is_utf16_with_a_byte_order_mark_and_windows_line_endings() {
        assert_eq!(utf16_file("a\nb"), [0xff, 0xfe, b'a', 0, b'\r', 0, b'\n', 0, b'b', 0]);
    }

    #[test]
    fn each_user_has_a_task_of_their_own_marked_by_a_file_under_their_home() {
        let mut env = env(false, "/Users/u/.codex");
        env.user = Some("jo".into());
        let task = TaskScheduler::new(&env);
        assert_eq!(task.name, "hotswap-jo");
        assert_eq!(
            task.definition,
            Path::new("/Users/u")
                .join("AppData")
                .join("Local")
                .join("hotswap")
                .join("logon-task.xml")
        );
        assert!(!task.is_installed());
        assert_eq!(task_name(None), "hotswap");
    }

    #[test]
    fn a_logon_task_refuses_a_moved_hotswap_home_before_it_changes_anything() {
        let dir = tempfile::tempdir().unwrap();
        let mut env = env(true, "/Users/u/.codex");
        env.home = dir.path().to_owned();
        env.user = Some("jo".into());
        let error = TaskScheduler::new(&env)
            .install(&ServiceSpec::new(PathBuf::from("hotswap.exe"), &env))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "a logon task can't carry HOTSWAP_HOME; install with --no-service"
        );
        assert!(!dir.path().join("AppData").exists());
    }

    #[test]
    fn the_logon_task_is_the_default_homes_and_never_a_moved_homes() {
        let dir = tempfile::tempdir().unwrap();
        let default = TaskScheduler::new(&env_at(dir.path(), false));
        let moved = TaskScheduler::new(&env_at(dir.path(), true));
        assert_eq!(default.installation(), Installation::Absent);
        files::create_private_dir(default.definition.parent().unwrap()).unwrap();
        files::write_atomic(
            &default.definition,
            &utf16_file(&task_xml(&spec(), "jo")),
            Owner::Private,
        )
        .unwrap();
        assert!(default.is_installed());
        assert_eq!(moved.installation(), Installation::OtherHome);
        assert!(!moved.is_installed());
    }

    #[cfg(unix)]
    #[test]
    fn task_scheduler_keeps_the_definition_when_the_task_is_still_there_after_a_refused_delete() {
        with_fake_commands(
            &[(
                "schtasks",
                r#"case "$*" in
                    "/end /tn hotswap") exit 0 ;;
                    "/delete /tn hotswap /f"|"/query /tn hotswap")
                        printf 'Access is denied.\n' >&2
                        exit 1 ;;
                    *) exit 99 ;;
                esac"#,
            )],
            |home| {
                let mut task = TaskScheduler::new(&env_at(home, false));
                task.tasks_folder = home.join("Tasks");
                std::fs::create_dir(&task.tasks_folder).unwrap();
                std::fs::write(task.tasks_folder.join("hotswap"), b"").unwrap();
                files::create_private_dir(task.definition.parent().unwrap()).unwrap();
                files::write_atomic(&task.definition, &utf16_file(&task_xml(&spec(), "jo")), Owner::Private).unwrap();

                let result = task.uninstall();

                assert_eq!(
                    std::fs::read_to_string(home.join("calls")).unwrap(),
                    "/end /tn hotswap\n/delete /tn hotswap /f\n/query /tn hotswap\n"
                );
                assert_eq!(
                    (result.is_err(), task.definition.is_file()),
                    (true, true),
                    "the task's file is still there"
                );
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn task_scheduler_removes_the_definition_when_the_task_is_gone_whatever_language_schtasks_says_it_in() {
        with_fake_commands(
            &[(
                "schtasks",
                r#"case "$*" in
                    "/end /tn hotswap"|"/delete /tn hotswap /f"|"/query /tn hotswap")
                        printf 'FEHLER: Das System kann den angegebenen Pfad nicht finden.\r\n' >&2
                        exit 1 ;;
                    *) exit 99 ;;
                esac"#,
            )],
            |home| {
                let mut task = TaskScheduler::new(&env_at(home, false));
                task.tasks_folder = home.join("Tasks");
                std::fs::create_dir(&task.tasks_folder).unwrap();
                files::create_private_dir(task.definition.parent().unwrap()).unwrap();
                files::write_atomic(&task.definition, &utf16_file(&task_xml(&spec(), "jo")), Owner::Private).unwrap();

                task.uninstall().unwrap();

                assert!(!task.definition.exists());
            },
        );
    }
}
