//! macOS: a launchd agent in the user's GUI session.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use hotswap_core::paths::HOTSWAP_HOME_VAR;
use hotswap_core::setup::ServiceState;
use hotswap_engine::ports::PortError;

use super::{ARGS, BackgroundService, Installation, ServiceSpec, unless_gone, write_file, xml_escape, xml_unescape};
use crate::env::Env;
use crate::files;
use crate::{command, io_error};

/// The launchd agent's label.
const LABEL: &str = "dev.hotswap.daemon";

/// The exit code of `launchctl print` for a service launchd doesn't have. Any other failure, such as a
/// refusal, leaves open whether it has it.
const NO_SUCH_SERVICE: i32 = 113;

/// launchd can refuse a new agent for a moment while the one it just removed winds down.
const BOOTSTRAP_TRIES: u32 = 20;
const BOOTSTRAP_RETRY: Duration = Duration::from_millis(100);

/// A launchd agent in `~/Library/LaunchAgents`, in the user's GUI session.
pub struct Launchd {
    plist: PathBuf,
    /// This home's `HOTSWAP_HOME`, which the agent must record to be this home's.
    moved_to: Option<PathBuf>,
}

impl Launchd {
    pub fn new(env: &Env) -> Self {
        Self {
            plist: env.home.join("Library/LaunchAgents").join(format!("{LABEL}.plist")),
            moved_to: env.folders.moved_to.clone(),
        }
    }

    fn installation(&self) -> Installation {
        Installation::read(&self.plist, self.moved_to.as_deref(), recorded_home)
    }

    fn bootstrap(&self, uid: &str) -> Result<(), PortError> {
        let mut tries = BOOTSTRAP_TRIES;
        loop {
            match launchctl(&bootstrap_args(uid, &self.plist)) {
                Err(_) if tries > 1 => {
                    tries -= 1;
                    thread::sleep(BOOTSTRAP_RETRY);
                }
                result => return result,
            }
        }
    }
}

impl BackgroundService for Launchd {
    fn is_installed(&self) -> bool {
        self.installation() == Installation::ThisHome
    }

    fn status(&self) -> ServiceState {
        self.installation()
            .state(|| user_id().is_ok_and(|uid| launchctl(&print_args(&uid)).is_ok()))
    }

    fn install(&self, spec: &ServiceSpec) -> Result<(), PortError> {
        write_file(&self.plist, &plist(spec))?;
        let uid = user_id()?;
        // Not loaded yet is the usual reason this fails, and leaves nothing to stop.
        let _ = launchctl(&bootout_args(&uid));
        self.bootstrap(&uid)
    }

    fn uninstall(&self) -> Result<(), PortError> {
        // The label is per user, not per home: only the home that installed the agent may unload it.
        if !self.is_installed() {
            return Ok(());
        }
        let uid = user_id()?;
        unless_gone(launchctl(&bootout_args(&uid)), || {
            command::output("launchctl", &print_args(&uid))
                .is_ok_and(|printed| printed.status.code() == Some(NO_SUCH_SERVICE))
        })?;
        files::remove_optional(&self.plist).map_err(io_error("remove the launchd agent"))
    }

    fn start(&self) -> Result<(), PortError> {
        let uid = user_id()?;
        // An agent that was unloaded by hand needs loading again; loading starts it.
        launchctl(&kickstart_args(&uid)).or_else(|_| self.bootstrap(&uid))
    }
}

fn user_id() -> Result<String, PortError> {
    Ok(command::run("id", &["-u"])?.trim().to_owned())
}

fn launchctl(args: &[String]) -> Result<(), PortError> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    command::run("launchctl", &args).map(drop)
}

fn target(uid: &str) -> String {
    format!("gui/{uid}/{LABEL}")
}

fn bootstrap_args(uid: &str, plist: &Path) -> Vec<String> {
    vec!["bootstrap".into(), format!("gui/{uid}"), plist.display().to_string()]
}

fn bootout_args(uid: &str) -> Vec<String> {
    vec!["bootout".into(), target(uid)]
}

/// Starts the agent.
fn kickstart_args(uid: &str) -> Vec<String> {
    vec!["kickstart".into(), target(uid)]
}

fn print_args(uid: &str) -> Vec<String> {
    vec!["print".into(), target(uid)]
}

/// The launchd agent. `KeepAlive` restarts the daemon only when it fails, as systemd's `on-failure` does: a
/// daemon that stops cleanly, or finds another one running, stays stopped.
fn plist(spec: &ServiceSpec) -> String {
    let mut text = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
        "<plist version=\"1.0\">\n",
        "<dict>\n",
    ));
    let mut line = |line: &str| {
        text.push_str(line);
        text.push('\n');
    };
    line(&format!("\t<key>Label</key>\n\t<string>{LABEL}</string>"));
    line("\t<key>ProgramArguments</key>\n\t<array>");
    line(&format!(
        "\t\t<string>{}</string>",
        xml_escape(&spec.program.display().to_string())
    ));
    line(&format!("\t\t<string>{ARGS}</string>"));
    line("\t</array>");
    if !spec.env.is_empty() {
        line("\t<key>EnvironmentVariables</key>\n\t<dict>");
        for (name, value) in &spec.env {
            line(&format!(
                "\t\t<key>{name}</key>\n\t\t<string>{}</string>",
                xml_escape(&value.to_string_lossy())
            ));
        }
        line("\t</dict>");
    }
    line("\t<key>RunAtLoad</key>\n\t<true/>");
    line("\t<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>");
    // The daemon writes its own log; anything else it prints has no reader.
    line("\t<key>StandardOutPath</key>\n\t<string>/dev/null</string>");
    line("\t<key>StandardErrorPath</key>\n\t<string>/dev/null</string>");
    line("</dict>\n</plist>");
    text
}

/// The `HOTSWAP_HOME` an agent records, read back from the `EnvironmentVariables` that `plist` writes. Its
/// values are escaped, so the key's tag can't appear inside one.
fn recorded_home(plist: &str) -> Option<String> {
    let (_, after_key) = plist.split_once(&format!("<key>{HOTSWAP_HOME_VAR}</key>"))?;
    let (value, _) = after_key
        .trim_start()
        .strip_prefix("<string>")?
        .split_once("</string>")?;
    Some(xml_unescape(value))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::super::testing::with_fake_commands;
    use super::super::testing::{HOMES, env, env_at, spec, with_path};
    use super::*;

    #[test]
    fn the_plist_sets_the_path_from_install_time() {
        let spec = ServiceSpec::new(
            PathBuf::from("/Users/u/.local/bin/hotswap"),
            &with_path(
                env(false, "/Users/u/.codex"),
                "/Users/u/.local/bin:/opt/a&b%c$d:/usr/bin",
            ),
        );
        assert!(plist(&spec).contains(
            "<key>EnvironmentVariables</key>\n\t<dict>\n\t\t<key>PATH</key>\n\t\t\
             <string>/Users/u/.local/bin:/opt/a&amp;b%c$d:/usr/bin</string>\n\t</dict>"
        ));
    }

    #[test]
    fn the_plist_runs_the_daemon_at_login_and_restarts_it_when_it_fails() {
        let text = plist(&spec());
        assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        for part in [
            "<key>Label</key>\n\t<string>dev.hotswap.daemon</string>",
            "<key>ProgramArguments</key>\n\t<array>\n\t\t<string>/Users/u/.local/bin/hotswap</string>\n\t\t<string>daemon</string>\n\t</array>",
            "<key>RunAtLoad</key>\n\t<true/>",
            "<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>",
            "<key>StandardErrorPath</key>\n\t<string>/dev/null</string>",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        assert!(!text.contains("EnvironmentVariables"));
        assert!(text.ends_with("</dict>\n</plist>\n"));
    }

    #[test]
    fn the_plist_escapes_paths_for_xml() {
        let spec = ServiceSpec::new(
            PathBuf::from("/Users/a<b>/\"q\"/it's/hotswap"),
            &env(true, "/Users/u/.codex"),
        );
        let text = plist(&spec);
        assert!(text.contains("<string>/Users/a&lt;b&gt;/&quot;q&quot;/it&apos;s/hotswap</string>"));
        assert!(text.contains(
            "<key>EnvironmentVariables</key>\n\t<dict>\n\t\t<key>HOTSWAP_HOME</key>\n\t\t<string>/tmp/hs &amp; co</string>\n\t</dict>"
        ));
    }

    #[test]
    fn launchctl_acts_on_the_agent_in_the_users_gui_session() {
        let plist = Path::new("/Users/u/Library/LaunchAgents/dev.hotswap.daemon.plist");
        assert_eq!(
            bootstrap_args("501", plist),
            [
                "bootstrap",
                "gui/501",
                "/Users/u/Library/LaunchAgents/dev.hotswap.daemon.plist"
            ]
        );
        assert_eq!(bootout_args("501"), ["bootout", "gui/501/dev.hotswap.daemon"]);
        assert_eq!(kickstart_args("501"), ["kickstart", "gui/501/dev.hotswap.daemon"]);
        assert_eq!(print_args("501"), ["print", "gui/501/dev.hotswap.daemon"]);
        assert_eq!(
            Launchd::new(&env(false, "/Users/u/.codex")).plist,
            PathBuf::from("/Users/u/Library/LaunchAgents/dev.hotswap.daemon.plist")
        );
    }

    #[test]
    fn the_plist_reads_back_the_hotswap_home_it_records() {
        assert_eq!(recorded_home(&plist(&spec())), None);
        let moved = ServiceSpec::new(
            PathBuf::from("/x/hotswap"),
            &with_path(env(true, "/Users/u/.codex"), "/usr/bin"),
        );
        assert_eq!(recorded_home(&plist(&moved)).as_deref(), Some("/tmp/hs & co"));
    }

    #[test]
    fn the_agent_is_this_homes_only_when_it_records_this_homes_hotswap_home() {
        for (installed_from, asked_from, expected) in HOMES {
            let dir = tempfile::tempdir().unwrap();
            let installer = env_at(dir.path(), installed_from);
            let launchd = Launchd::new(&installer);
            write_file(
                &launchd.plist,
                &plist(&ServiceSpec::new(PathBuf::from("/x/hotswap"), &installer)),
            )
            .unwrap();
            let asker = Launchd::new(&env_at(dir.path(), asked_from));
            assert_eq!(asker.installation(), expected, "{installed_from} {asked_from}");
            assert_eq!(asker.is_installed(), expected == Installation::ThisHome);
        }
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Launchd::new(&env_at(dir.path(), false)).installation(),
            Installation::Absent
        );
    }

    #[cfg(unix)]
    #[test]
    fn launchd_keeps_the_agent_when_it_cant_tell_whether_it_was_removed() {
        with_fake_commands(
            &[
                ("id", "test \"$*\" = '-u' && printf '501\\n'"),
                (
                    "launchctl",
                    r#"case "$*" in
                        "bootout gui/501/dev.hotswap.daemon"|"print gui/501/dev.hotswap.daemon")
                            printf 'Permission denied\n' >&2
                            exit 1 ;;
                        *) exit 99 ;;
                    esac"#,
                ),
            ],
            |home| {
                let agent = Launchd::new(&env_at(home, false));
                write_file(&agent.plist, &plist(&spec())).unwrap();

                let result = agent.uninstall();

                assert_eq!(
                    std::fs::read_to_string(home.join("calls")).unwrap(),
                    "-u\nbootout gui/501/dev.hotswap.daemon\nprint gui/501/dev.hotswap.daemon\n"
                );
                assert_eq!(
                    (result.is_err(), agent.plist.is_file()),
                    (true, true),
                    "a denied lookup cannot confirm absence"
                );
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn launchd_removes_the_agents_file_when_launchd_answers_it_has_no_such_agent() {
        with_fake_commands(
            &[
                ("id", "test \"$*\" = '-u' && printf '501\\n'"),
                (
                    "launchctl",
                    r#"case "$*" in
                        "bootout gui/501/dev.hotswap.daemon") exit 3 ;;
                        "print gui/501/dev.hotswap.daemon") exit 113 ;;
                        *) exit 99 ;;
                    esac"#,
                ),
            ],
            |home| {
                let agent = Launchd::new(&env_at(home, false));
                write_file(&agent.plist, &plist(&spec())).unwrap();

                agent.uninstall().unwrap();

                assert!(!agent.plist.exists());
            },
        );
    }
}
