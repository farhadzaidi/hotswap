//! How a command prints: the daemon's result in the view the command asked for, the colors and time zone
//! of its text, and the lines of the commands that make their own.

use std::io::{self, IsTerminal, Write};

use hotswap_adapters::{Env, SystemClock};
use hotswap_core::output::results::{self, Text};
use hotswap_core::output::style::Style;
use hotswap_core::output::{Printout, list, messages, reset};
use hotswap_core::settings::{DebugSettings, EarlySwitch};
use hotswap_engine::ports::Clock;
use hotswap_protocol::error::ApiError;
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::settings::{self as api_settings, SettingsView};
use jiff::tz::TimeZone;
use thiserror::Error;

use crate::cli::View;
use crate::client::Reply;
use crate::local;

/// A result the command can't show as asked, or that fails the command after it is shown.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum Failed {
    /// One line, which the command prints after `hotswap: `.
    #[error("{0}")]
    Message(String),
    /// A report the command prints as it is, on standard error.
    #[error("{}", .0.join("\n"))]
    Report(Vec<String>),
    /// The command printed its lines already, and fails with nothing more to say.
    #[error("")]
    Shown,
}

/// Writes a line to standard error. When that fails there is nowhere left to say so, and the command
/// still exits with its own code rather than panic, as `eprintln!` would.
pub fn to_stderr(line: impl std::fmt::Display) {
    let _ = writeln!(io::stderr(), "{line}");
}

/// How text is drawn: in color or not, and in which time zone.
struct Format {
    style: Style,
    tz: TimeZone,
}

impl Format {
    /// For standard output: colors only on a terminal, and only when `NO_COLOR` is unset.
    fn for_stdout() -> Self {
        Self::on(io::stdout().is_terminal())
    }

    /// For standard error, where a report goes.
    fn for_stderr() -> Self {
        Self::on(io::stderr().is_terminal())
    }

    fn on(is_terminal: bool) -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
        Self {
            style: Style::new(is_terminal, no_color),
            tz: SystemClock.time_zone(),
        }
    }
}

/// What to print for a result in a view. The debug view reads the overrides the API keeps private from
/// `settings.json`, which the daemon wrote.
///
/// # Errors
///
/// Returns an error when the result isn't the one the view shows, as from a newer daemon.
fn text(reply: &Reply, view: &View, format: &Format, env: &Env) -> Result<Text, Failed> {
    let lines = |lines: Vec<String>| Text {
        lines,
        ..Text::default()
    };
    match (view, &reply.outcome) {
        (View::Result | View::Reset { .. }, outcome) => Ok(results::text(outcome, SystemClock.now(), &format.tz)),
        (View::List { json: true }, Outcome::Accounts { .. }) => {
            // The snapshot as the daemon sent it, so values this build doesn't know survive.
            let snapshot = reply.raw.get("accounts").unwrap_or(&reply.raw);
            let json = serde_json::to_string_pretty(snapshot).map_err(|error| Failed::Message(error.to_string()))?;
            Ok(lines(vec![json]))
        }
        (View::List { json: false }, Outcome::Accounts { accounts }) => {
            // Whether an app is installed depends on the PATH the person runs it from, which only this
            // process has: the daemon runs with the service's. So the command adds it here, as `doctor` and
            // `install` do, and the snapshot, which hosts read too, stays the daemon's alone.
            let paths = local::settings(env).map(|settings| settings.paths).unwrap_or_default();
            let commands_not_found = local::commands_not_found(env, &paths);
            Ok(lines(list::render(
                accounts,
                &commands_not_found,
                format.style,
                &format.tz,
            )))
        }
        (View::ResetList { name }, Outcome::Accounts { accounts }) => {
            list::render_resets(accounts, name.as_deref(), format.style, &format.tz)
                .map(lines)
                .map_err(Failed::Report)
        }
        (View::AutoSwap, Outcome::Settings { settings }) => Ok(lines(results::auto_swap_status(&settings.auto_swap))),
        (View::Debug, Outcome::Settings { settings }) => {
            let saved = local::settings(env).map(|saved| saved.debug).unwrap_or_default();
            Ok(lines(messages::debug_status(&debug_settings(settings, saved))))
        }
        (View::List { .. } | View::ResetList { .. } | View::AutoSwap | View::Debug, _) => {
            Err(Failed::Message(messages::daemon_other_version().to_string()))
        }
    }
}

/// The debug settings to show: logging and the early switch as the daemon answered, and the other
/// overrides as `settings.json` has them, since a client can't change those.
fn debug_settings(view: &SettingsView, saved: DebugSettings) -> DebugSettings {
    let mut debug = saved;
    debug.log = view.debug.log;
    debug.early_switch = match view.debug.early_switch {
        api_settings::EarlySwitch::Off => Some(EarlySwitch::Off),
        api_settings::EarlySwitch::Percent { percent } => Some(EarlySwitch::Percent(percent)),
        api_settings::EarlySwitch::Default | api_settings::EarlySwitch::Other => None,
    };
    debug
}

/// Prints a result in a view.
///
/// # Errors
///
/// Returns what fails the command: a result the view can't show, or a failure the result reports.
pub fn show(reply: &Reply, view: &View, env: &Env) -> Result<(), Failed> {
    let text = text(reply, view, &Format::for_stdout(), env)?;
    let mut lines = String::new();
    for line in &text.lines {
        lines.push_str(line);
        lines.push('\n');
    }
    print(&lines)?;
    for warning in text.warnings {
        to_stderr(warning);
    }
    text.failure.map_or(Ok(()), |failure| Err(Failed::Message(failure)))
}

/// What a command prints when the daemon refused its request: `reset` reports it, and every other command
/// prints the message as one line.
pub fn refused(error: ApiError, view: &View) -> Failed {
    match view {
        View::Reset { name } => {
            let format = Format::for_stderr();
            let now = jiff::Timestamp::now();
            Failed::Report(reset::refused(&error, name, format.style, now, &format.tz))
        }
        View::Result | View::List { .. } | View::ResetList { .. } | View::AutoSwap | View::Debug => {
            Failed::Message(error.message)
        }
    }
}

/// Prints text as it is.
///
/// # Errors
///
/// Returns an error when standard output can't take it, such as a file on a full disk.
pub fn print(text: &str) -> Result<(), Failed> {
    write_out(&mut io::stdout().lock(), text)
}

/// Writes all of the text, so a command whose output was cut short doesn't exit as if it was all there.
fn write_out(out: &mut impl Write, text: &str) -> Result<(), Failed> {
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        // A reader that went away, such as a pager that quit, wants no more, which is no failure.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(error) => Err(Failed::Message(format!("couldn't write the output: {error}"))),
        Ok(()) => Ok(()),
    }
}

/// Prints each line, ending the last one too.
///
/// # Errors
///
/// Returns an error when standard output can't take them.
pub fn print_lines(lines: &[String]) -> Result<(), Failed> {
    let mut text = lines.join("\n");
    text.push('\n');
    print(&text)
}

/// Prints a command's lines, then fails the command when they say it failed.
///
/// # Errors
///
/// Returns `Failed::Shown` when the printout failed, or an error when standard output can't take it.
pub fn finish(printout: &Printout) -> Result<(), Failed> {
    print_lines(&printout.lines)?;
    if printout.failed { Err(Failed::Shown) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    /// Standard output that fails every write with `kind`.
    struct FailingOutput(io::ErrorKind);

    impl Write for FailingOutput {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(self.0.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn output_that_cant_be_written_fails_the_command_unless_its_reader_went_away() {
        assert_eq!(
            write_out(&mut FailingOutput(io::ErrorKind::StorageFull), "{}\n"),
            Err(Failed::Message(String::from(
                "couldn't write the output: no storage space"
            )))
        );
        assert_eq!(write_out(&mut FailingOutput(io::ErrorKind::BrokenPipe), "{}\n"), Ok(()));
        let mut written = Vec::new();
        assert_eq!(write_out(&mut written, "{}\n"), Ok(()));
        assert_eq!(written, b"{}\n");
    }

    struct BufferedOutput {
        written: Vec<u8>,
        flush_error: io::ErrorKind,
    }

    impl Write for BufferedOutput {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(self.flush_error.into())
        }
    }

    #[test]
    fn failing_to_flush_complete_output_fails_unless_the_reader_went_away() {
        for (flush_error, expected) in [
            (
                io::ErrorKind::StorageFull,
                Err(Failed::Message("couldn't write the output: no storage space".into())),
            ),
            (io::ErrorKind::BrokenPipe, Ok(())),
        ] {
            let mut output = BufferedOutput {
                written: Vec::new(),
                flush_error,
            };
            assert_eq!(write_out(&mut output, "{}\n"), expected);
            assert_eq!(output.written, b"{}\n");
        }
    }

    use std::path::PathBuf;

    use hotswap_adapters::Folders;
    use hotswap_protocol::accounts::{Accounts, ActiveAccount, App, AppEntry, Service};
    use hotswap_protocol::error::ErrorCode;
    use hotswap_protocol::hello::{DaemonHello, DaemonInfo};
    use hotswap_protocol::settings::{AppAutoSwap, AutoSwapSettings, DebugSettings as ApiDebug};
    use serde_json::json;

    use super::*;

    fn format() -> Format {
        Format {
            style: Style::Plain,
            tz: TimeZone::UTC,
        }
    }

    fn env() -> Env {
        Env {
            home: PathBuf::from("/nowhere/home"),
            user: None,
            codex_home: PathBuf::from("/nowhere/home/.codex"),
            folders: Folders::moved_to(PathBuf::from("/nowhere/hs")),
            path: None,
            pathext: None,
        }
    }

    fn reply(outcome: Outcome) -> Reply {
        Reply {
            hello: DaemonHello {
                api_version: 1,
                daemon: DaemonInfo {
                    version: "0.1.0".into(),
                    run_id: "r".into(),
                },
                capabilities: vec![],
            },
            raw: serde_json::to_value(&outcome).unwrap(),
            outcome,
        }
    }

    fn snapshot() -> Outcome {
        Outcome::Accounts {
            accounts: Accounts {
                as_of: "2026-11-07T12:00:00Z".parse::<jiff::Timestamp>().unwrap().into(),
                apps: vec![AppEntry {
                    app: App::Codex,
                    service: Service::OpenAi,
                    setup_problem: None,
                    auto_swap: None,
                    active: ActiveAccount::None,
                    last_switch: None,
                    settling_until: None,
                    chat_signed_out: false,
                    threadless_rollouts: 0,
                    accounts: vec![],
                }],
            },
        }
    }

    fn settings(early_switch: api_settings::EarlySwitch) -> Outcome {
        Outcome::Settings {
            settings: SettingsView {
                auto_swap: AutoSwapSettings {
                    default: true,
                    apps: vec![AppAutoSwap {
                        app: App::Codex,
                        on: false,
                        follows_default: false,
                    }],
                },
                debug: ApiDebug {
                    log: true,
                    early_switch,
                    overrides: false,
                },
            },
        }
    }

    fn list(json: bool) -> View {
        View::List { json }
    }

    #[test]
    fn the_list_is_drawn_plain_off_a_terminal() {
        let shown = text(&reply(snapshot()), &list(false), &format(), &env()).unwrap();
        assert!(shown.lines.iter().any(|line| line.contains("CODEX")));
        assert!(shown.lines.iter().all(|line| !line.contains('\u{1b}')));
    }

    #[test]
    fn the_list_says_an_app_whose_command_isnt_on_this_commands_path_isnt_installed() {
        // No `PATH`, and the settings put the Codex app, whose bundled `codex` also counts, where nothing
        // is: so no `codex` on any machine, whatever the daemon's snapshot says.
        let dir = tempfile::tempdir().unwrap();
        let settings = json!({"paths": {"codex_app": dir.path().join("ChatGPT.app")}});
        std::fs::write(dir.path().join("settings.json"), settings.to_string()).unwrap();
        let env = Env {
            folders: Folders::moved_to(dir.path().to_owned()),
            ..env()
        };
        let shown = text(&reply(snapshot()), &list(false), &format(), &env).unwrap();
        assert!(
            shown
                .lines
                .iter()
                .any(|line| line.starts_with("  ! codex isn't installed (")),
            "{:?}",
            shown.lines
        );
        assert!(
            !shown.lines.iter().any(|line| line.contains("not logged in")),
            "{:?}",
            shown.lines
        );
    }

    #[test]
    fn the_json_list_prints_the_snapshot_as_the_daemon_sent_it() {
        let mut sent = reply(snapshot());
        sent.raw["accounts"]["from_a_newer_daemon"] = json!(true);
        let shown = text(&sent, &list(true), &format(), &env()).unwrap();
        let printed: serde_json::Value = serde_json::from_str(&shown.lines.join("\n")).unwrap();
        assert_eq!(printed, sent.raw["accounts"]);
        assert_eq!(printed["from_a_newer_daemon"], json!(true));
    }

    #[test]
    fn the_settings_show_as_the_command_asked() {
        let auto = text(
            &reply(settings(api_settings::EarlySwitch::Default)),
            &View::AutoSwap,
            &format(),
            &env(),
        )
        .unwrap();
        assert_eq!(auto.lines, ["auto-swap default: on", "codex: off"]);
        let debug = text(
            &reply(settings(api_settings::EarlySwitch::Percent { percent: 70 })),
            &View::Debug,
            &format(),
            &env(),
        )
        .unwrap();
        assert_eq!(debug.lines, ["detailed logging: on", "debug.early_switch: 70%"]);
    }

    #[test]
    fn a_result_the_view_does_not_show_fails() {
        assert!(text(&reply(Outcome::Other), &list(false), &format(), &env()).is_err());
        assert!(text(&reply(snapshot()), &View::Debug, &format(), &env()).is_err());
        assert!(
            text(
                &reply(Outcome::Other),
                &View::ResetList { name: None },
                &format(),
                &env()
            )
            .is_err()
        );
    }

    #[test]
    fn a_result_shown_as_it_is_prints_its_lines() {
        assert_eq!(
            text(&reply(Outcome::SignInCancelled), &View::Result, &format(), &env()).unwrap(),
            Text::default()
        );
    }

    #[test]
    fn reset_list_for_a_name_no_app_has_fails_with_a_report() {
        let view = View::ResetList {
            name: Some("nobody".into()),
        };
        assert_eq!(
            text(&reply(snapshot()), &view, &format(), &env()),
            Err(Failed::Report(vec![
                "  ✗ No saved account is named nobody".into(),
                String::new(),
                "    Next:  hotswap list".into(),
            ]))
        );
        let all = text(&reply(snapshot()), &View::ResetList { name: None }, &format(), &env()).unwrap();
        assert_eq!(all.lines, ["No banked resets."]);
    }

    #[test]
    fn a_refused_reset_is_a_report_and_any_other_refusal_its_message() {
        let error = || ApiError {
            code: ErrorCode::NoResets,
            message: "work has no banked resets".into(),
            details: None,
        };
        let reset = View::Reset { name: "work".into() };
        assert_eq!(
            refused(error(), &reset),
            Failed::Report(vec!["  ✗ work has no banked resets".into()])
        );
        assert_eq!(
            refused(error(), &View::Result),
            Failed::Message("work has no banked resets".into())
        );
    }
}
