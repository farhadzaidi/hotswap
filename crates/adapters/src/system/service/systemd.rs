//! Linux: a systemd user unit.

use std::path::{Path, PathBuf};

use hotswap_core::output::messages;
use hotswap_core::paths::HOTSWAP_HOME_VAR;
use hotswap_core::setup::ServiceState;
use hotswap_engine::ports::PortError;

use super::{ARGS, BackgroundService, DESCRIPTION, Installation, ServiceSpec, write_file};
use crate::env::Env;
use crate::files::{self, Owner};
use crate::{command, io_error};

/// The systemd user unit's name.
const UNIT: &str = "hotswap.service";

/// systemd's command for its user service manager.
const SYSTEMCTL: &str = "systemctl";

/// The key of a unit line that sets one variable, which the unit writes and reads back.
const ENVIRONMENT: &str = "Environment=";

/// A systemd user unit in `~/.config/systemd/user`.
pub struct Systemd {
    unit: PathBuf,
    /// This home's `HOTSWAP_HOME`, which the unit must record to be this home's.
    moved_to: Option<PathBuf>,
    /// The user the unit runs for, whose lingering `loginctl` reports.
    user: Option<String>,
    /// `systemctl`, where `PATH` finds it, or `None` on a system without systemd, as in most containers.
    systemctl: Option<PathBuf>,
}

impl Systemd {
    pub fn new(env: &Env) -> Self {
        Self {
            unit: env.home.join(".config/systemd/user").join(UNIT),
            moved_to: env.folders.moved_to.clone(),
            user: env.user.clone(),
            systemctl: command::find_program(&[PathBuf::from(SYSTEMCTL)], &env.program_search()),
        }
    }

    fn installation(&self) -> Installation {
        Installation::read(&self.unit, self.moved_to.as_deref(), recorded_home)
    }

    /// `systemctl`, or the error that says this system has no systemd.
    fn systemctl_program(&self) -> Result<&Path, PortError> {
        self.systemctl
            .as_deref()
            .ok_or_else(|| PortError::new(messages::NO_SYSTEMD))
    }

    /// Runs `systemctl --user` with `args`.
    fn systemctl(&self, args: &[&str]) -> Result<(), PortError> {
        systemctl(self.systemctl_program()?, args)
    }
}

impl BackgroundService for Systemd {
    /// Without systemd nothing runs a unit's file, such as one an install that failed there left, so
    /// there is no service, and nothing to start or remove.
    fn is_installed(&self) -> bool {
        self.systemctl.is_some() && self.installation() == Installation::ThisHome
    }

    fn status(&self) -> ServiceState {
        match &self.systemctl {
            None => ServiceState::NoServiceManager,
            Some(program) => self
                .installation()
                .state(|| systemctl(program, &["is-enabled", UNIT]).is_ok()),
        }
    }

    /// Fails before writing the unit where there is no systemd to run it.
    fn install(&self, spec: &ServiceSpec) -> Result<(), PortError> {
        let program = self.systemctl_program()?;
        write_file(&self.unit, &unit(spec))?;
        for args in install_commands(UNIT) {
            systemctl(program, &args)?;
        }
        Ok(())
    }

    fn uninstall(&self) -> Result<(), PortError> {
        // The unit name is per user, not per home: only the home that installed it may stop it.
        if !self.is_installed() {
            return Ok(());
        }
        // The unit's file is there, so systemd knows the unit, and a failure means it may still be enabled.
        self.systemctl(&["disable", "--now", UNIT])?;
        let contents = files::read_optional(&self.unit).map_err(io_error("read the systemd unit"))?;
        files::remove_optional(&self.unit).map_err(io_error("remove the systemd unit"))?;
        // Until a reload, systemd still has the unit loaded. The file goes back when the reload fails, so
        // the next uninstall sees the unit as installed and reloads again.
        self.systemctl(&["daemon-reload"]).inspect_err(|_| {
            if let Some(contents) = &contents {
                // The reload's failure is the one to report; a unit that can't be put back is no worse
                // off than one that wasn't.
                let _ = files::write_atomic(&self.unit, contents, Owner::Private);
            }
        })
    }

    fn start(&self) -> Result<(), PortError> {
        self.systemctl(&["start", UNIT])
    }

    /// systemd stops a user's units when the user's last session ends, unless lingering is on.
    fn stops_at_logout(&self) -> Option<String> {
        let user = self.user.as_deref()?;
        let linger = command::run("loginctl", &["show-user", user, "--property=Linger", "--value"]).ok()?;
        lingering_off(&linger).then(|| user.to_owned())
    }
}

/// Whether `loginctl`'s answer for the `Linger` property says lingering is off.
fn lingering_off(answer: &str) -> bool {
    answer.trim() == "no"
}

fn systemctl(program: &Path, args: &[&str]) -> Result<(), PortError> {
    let args: Vec<&str> = ["--user"].into_iter().chain(args.iter().copied()).collect();
    command::run(program, &args).map(drop)
}

/// `systemctl --user` runs these, in order, after writing the unit. A restart, not a start, so a daemon
/// already running picks up a new build.
fn install_commands(unit: &str) -> [Vec<&str>; 3] {
    [vec!["daemon-reload"], vec!["enable", unit], vec!["restart", unit]]
}

/// The systemd user unit.
fn unit(spec: &ServiceSpec) -> String {
    let mut lines = vec![
        format!("[Unit]\nDescription={DESCRIPTION}\n\n[Service]"),
        format!(
            "ExecStart={} {ARGS}",
            systemd_quote(&spec.program.display().to_string(), true),
        ),
    ];
    for (name, value) in &spec.env {
        lines.push(format!(
            "{ENVIRONMENT}{}",
            systemd_quote(&format!("{name}={}", value.to_string_lossy()), false)
        ));
    }
    lines.push(String::from("Restart=on-failure"));
    lines.push(String::from("\n[Install]\nWantedBy=default.target\n"));
    lines.join("\n")
}

/// One word in double quotes, as systemd reads it: C-style escapes, `%%` for a literal `%`, and in a
/// command line `$$` for a literal `$`.
fn systemd_quote(word: &str, command_line: bool) -> String {
    let mut quoted = String::from("\"");
    for c in word.chars() {
        match c {
            '\\' => quoted.push_str(r"\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str(r"\n"),
            '%' => quoted.push_str("%%"),
            '$' if command_line => quoted.push_str("$$"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// The `HOTSWAP_HOME` a unit records, read back from the `Environment=` lines `unit` writes.
fn recorded_home(unit: &str) -> Option<String> {
    unit.lines()
        .filter_map(|line| line.strip_prefix(ENVIRONMENT))
        .map(systemd_unquote)
        .find_map(|assignment| {
            let (name, value) = assignment.split_once('=')?;
            (name == HOTSWAP_HOME_VAR).then(|| value.to_owned())
        })
}

/// Reverses `systemd_quote` for a word outside a command line.
fn systemd_unquote(word: &str) -> String {
    let word = word
        .strip_prefix('"')
        .and_then(|word| word.strip_suffix('"'))
        .unwrap_or(word);
    let mut unquoted = String::with_capacity(word.len());
    let mut chars = word.chars();
    while let Some(c) = chars.next() {
        match (c, chars.clone().next()) {
            ('\\', Some('n')) => {
                chars.next();
                unquoted.push('\n');
            }
            ('\\', Some(escaped)) | ('%', Some(escaped @ '%')) => {
                chars.next();
                unquoted.push(escaped);
            }
            (c, _) => unquoted.push(c),
        }
    }
    unquoted
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::fs;

    #[cfg(unix)]
    use super::super::testing::with_fake_commands;
    use super::super::testing::{HOMES, env, env_at, spec, with_path};
    use super::*;

    #[test]
    fn only_loginctls_no_means_lingering_is_off() {
        assert!(lingering_off("no\n"));
        assert!(!lingering_off("yes\n"));
        assert!(!lingering_off(""));
    }

    #[test]
    fn the_unit_sets_the_path_from_install_time() {
        let spec = ServiceSpec::new(
            PathBuf::from("/Users/u/.local/bin/hotswap"),
            &with_path(
                env(false, "/Users/u/.codex"),
                "/Users/u/.local/bin:/opt/a&b%c$d:/usr/bin",
            ),
        );
        assert!(
            unit(&spec).contains("\nEnvironment=\"PATH=/Users/u/.local/bin:/opt/a&b%%c$d:/usr/bin\"\n"),
            "{}",
            unit(&spec)
        );
    }

    #[test]
    fn the_unit_restarts_the_daemon_on_failure_and_starts_with_the_session() {
        assert_eq!(
            unit(&spec()),
            "[Unit]\nDescription=hotswap daemon\n\n[Service]\nExecStart=\"/Users/u/.local/bin/hotswap\" daemon\n\
             Restart=on-failure\n\n[Install]\nWantedBy=default.target\n"
        );
        assert_eq!(
            Systemd::new(&env(false, "/Users/u/.codex")).unit,
            PathBuf::from("/Users/u/.config/systemd/user/hotswap.service")
        );
    }

    #[test]
    fn the_unit_quotes_paths_and_variables_for_systemd() {
        let spec = ServiceSpec::new(
            PathBuf::from("/home/u/50% \"x\"/$y\\z/hotswap"),
            &env(true, "/home/u/.codex"),
        );
        let text = unit(&spec);
        assert!(
            text.contains("ExecStart=\"/home/u/50%% \\\"x\\\"/$$y\\\\z/hotswap\" daemon\n"),
            "{text}"
        );
        assert!(text.contains("Environment=\"HOTSWAP_HOME=/tmp/hs & co\"\n"), "{text}");
        assert_eq!(systemd_quote("$a%", false), "\"$a%%\"");
    }

    #[test]
    fn systemctl_reloads_enables_and_restarts_the_unit_on_install() {
        let expected: [Vec<&str>; 3] = [
            vec!["daemon-reload"],
            vec!["enable", "hotswap.service"],
            vec!["restart", "hotswap.service"],
        ];
        assert_eq!(install_commands("hotswap.service"), expected);
    }

    #[test]
    fn the_unit_reads_back_the_hotswap_home_it_records() {
        assert_eq!(recorded_home(&unit(&spec())), None);
        let moved = |home: &str| {
            let mut env = env(true, "/home/u/.codex");
            env.folders = crate::env::Folders::moved_to(PathBuf::from(home));
            recorded_home(&unit(&ServiceSpec::new(PathBuf::from("/x/hotswap"), &env)))
        };
        assert_eq!(moved("/tmp/hs & co").as_deref(), Some("/tmp/hs & co"));
        let odd = "/home/u/50% \"x\"/$y\\z\nw";
        assert_eq!(moved(odd).as_deref(), Some(odd));
    }

    #[test]
    fn the_unit_is_this_homes_only_when_it_records_this_homes_hotswap_home() {
        for (installed_from, asked_from, expected) in HOMES {
            let dir = tempfile::tempdir().unwrap();
            let installer = env_at(dir.path(), installed_from);
            let systemd = Systemd::new(&installer);
            write_file(
                &systemd.unit,
                &unit(&ServiceSpec::new(PathBuf::from("/x/hotswap"), &installer)),
            )
            .unwrap();
            let asker = with_systemctl(Systemd::new(&env_at(dir.path(), asked_from)));
            assert_eq!(asker.installation(), expected, "{installed_from} {asked_from}");
            assert_eq!(asker.is_installed(), expected == Installation::ThisHome);
        }
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Systemd::new(&env_at(dir.path(), false)).installation(),
            Installation::Absent
        );
    }

    /// The backend as where `systemctl` is installed, for a test that runs no command.
    fn with_systemctl(service: Systemd) -> Systemd {
        Systemd {
            systemctl: Some(PathBuf::from("/usr/bin/systemctl")),
            ..service
        }
    }

    #[test]
    fn without_systemctl_a_units_file_is_no_service_so_uninstall_has_nothing_to_remove() {
        let dir = tempfile::tempdir().unwrap();
        let no_systemctl = dir.path().join("bin");
        std::fs::create_dir(&no_systemctl).unwrap();
        let env = with_path(env_at(dir.path(), false), &no_systemctl.to_string_lossy());
        let service = Systemd::new(&env);
        // As an install that found no systemctl left it.
        write_file(
            &service.unit,
            &unit(&ServiceSpec::new(PathBuf::from("/x/hotswap"), &env)),
        )
        .unwrap();
        assert_eq!(service.installation(), Installation::ThisHome);

        assert!(!service.is_installed());
        service.uninstall().unwrap();
        assert_eq!(service.status(), ServiceState::NoServiceManager);
    }

    #[test]
    fn without_systemctl_install_fails_saying_hotswap_needs_systemd_and_writes_no_unit() {
        let dir = tempfile::tempdir().unwrap();
        let no_systemctl = dir.path().join("bin");
        std::fs::create_dir(&no_systemctl).unwrap();
        let service = Systemd::new(&with_path(env_at(dir.path(), false), &no_systemctl.to_string_lossy()));

        assert_eq!(
            service.install(&spec()),
            Err(PortError::new(
                "this system has no systemd user service manager (no systemctl), so hotswap can't keep \
                 switching in the background; hotswap needs systemd and doesn't fit a system without it"
            ))
        );
        assert!(!service.unit.exists());
        assert!(service.start().is_err());
    }

    #[cfg(unix)]
    fn with_fake_systemctl(script: &str, check: impl FnOnce(&Systemd, &std::path::Path)) {
        with_fake_commands(&[("systemctl", script)], |home| {
            let env = with_path(env_at(home, false), &home.to_string_lossy());
            let service = Systemd::new(&env);
            write_file(&service.unit, &unit(&spec())).unwrap();
            check(&service, home);
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_systemd_disable_failure_keeps_the_unit_for_another_uninstall() {
        with_fake_systemctl(
            r#"case "$*" in
                "--user disable --now hotswap.service") test -f "$HOME/allow-disable" ;;
                "--user daemon-reload") exit 0 ;;
                *) exit 99 ;;
            esac"#,
            |service, home| {
                assert!(service.uninstall().is_err());
                assert!(service.unit.is_file());
                assert_eq!(
                    fs::read_to_string(home.join("calls")).unwrap(),
                    "--user disable --now hotswap.service\n"
                );
                fs::write(home.join("allow-disable"), "").unwrap();
                service.uninstall().unwrap();
                assert!(!service.unit.exists());
                assert_eq!(
                    fs::read_to_string(home.join("calls")).unwrap(),
                    "--user disable --now hotswap.service\n--user disable --now hotswap.service\n--user daemon-reload\n"
                );
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_retries_a_failed_systemd_reload() {
        with_fake_systemctl(
            r#"case "$*" in
                "--user disable --now hotswap.service") exit 0 ;;
                "--user daemon-reload") test -f "$HOME/allow-reload" ;;
                *) exit 99 ;;
            esac"#,
            |service, home| {
                assert!(service.uninstall().is_err());
                assert_eq!(
                    fs::read_to_string(home.join("calls")).unwrap(),
                    "--user disable --now hotswap.service\n--user daemon-reload\n"
                );
                fs::write(home.join("allow-reload"), "").unwrap();
                service.uninstall().unwrap();
                let calls = fs::read_to_string(home.join("calls")).unwrap();
                assert_eq!(calls.lines().filter(|line| *line == "--user daemon-reload").count(), 2);
                assert!(!service.unit.exists());
            },
        );
    }
}
