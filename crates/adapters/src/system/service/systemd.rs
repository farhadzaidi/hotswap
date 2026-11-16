//! Linux: a systemd user unit.

use std::path::PathBuf;

use hotswap_core::setup::ServiceState;
use hotswap_engine::ports::PortError;

use super::{ARGS, BackgroundService, DESCRIPTION, ServiceSpec, write_file};
use crate::env::Env;
use crate::files;
use crate::{command, io_error};

/// The systemd user unit's name.
const UNIT: &str = "hotswap.service";

/// A systemd user unit in `~/.config/systemd/user`.
pub struct Systemd {
    unit: PathBuf,
}

impl Systemd {
    pub fn new(env: &Env) -> Self {
        Self {
            unit: env.home.join(".config/systemd/user").join(UNIT),
        }
    }
}

impl BackgroundService for Systemd {
    fn is_installed(&self) -> bool {
        self.unit.exists()
    }

    fn status(&self) -> ServiceState {
        if !self.is_installed() {
            return ServiceState::NotInstalled;
        }
        ServiceState::Installed {
            loaded: systemctl(&["is-enabled", UNIT]).is_ok(),
        }
    }

    fn install(&self, spec: &ServiceSpec) -> Result<(), PortError> {
        write_file(&self.unit, &unit(spec))?;
        for args in install_commands(UNIT) {
            systemctl(&args)?;
        }
        Ok(())
    }

    fn uninstall(&self) -> Result<(), PortError> {
        // The unit name is per user, not per home: only the home that installed it may stop it.
        if !self.unit.exists() {
            return Ok(());
        }
        // Fails only when the unit isn't known, which leaves nothing to stop.
        let _ = systemctl(&["disable", "--now", UNIT]);
        files::remove_optional(&self.unit).map_err(io_error("remove the systemd unit"))?;
        systemctl(&["daemon-reload"])
    }

    fn start(&self) -> Result<(), PortError> {
        systemctl(&["start", UNIT])
    }

    fn restart(&self) -> Result<(), PortError> {
        systemctl(&["restart", UNIT])
    }
}

fn systemctl(args: &[&str]) -> Result<(), PortError> {
    let args: Vec<&str> = ["--user"].into_iter().chain(args.iter().copied()).collect();
    command::run("systemctl", &args).map(drop)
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
            "Environment={}",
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

#[cfg(test)]
mod tests {
    use super::super::testing::{env, spec, with_path};
    use super::*;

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
}
