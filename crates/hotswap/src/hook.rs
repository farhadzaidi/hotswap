//! The hook client, which Claude Code and Codex run at the end of each turn. It is a client of
//! `session.turn_ended`, and must never get in the apps' way: it starts no daemon, and whatever goes wrong
//! it exits 0 and prints nothing. Only a `continue` verdict prints, to standard error, with exit code 2.
//! In a session whose host reports its turns itself, it does nothing at all.

use std::ffi::OsString;
use std::io::{self, Read};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use hotswap_core::model::App;
use hotswap_core::session;
use hotswap_core::session::hook::HookEvent;
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_protocol::session::{Session, TurnEnded, TurnOutcome};
use serde::Deserialize;

/// How long input that is slow to arrive on a non-blocking standard input gets.
const INPUT_WAIT: Duration = Duration::from_secs(5);
/// The pause between reads while that input hasn't arrived.
const INPUT_RETRY: Duration = Duration::from_millis(2);

/// The exit code that makes the app pass standard error to the session, which continues.
const WAKE_EXIT: u8 = 2;

/// Reports the turn end to a running daemon and waits for its verdict, which may take hours.
pub fn run(args: &[String]) -> ExitCode {
    let hooks = std::env::var(session::hook::HOOKS_VAR).ok();
    if session::hook::hooks_off(hooks.as_deref()) {
        return ExitCode::SUCCESS;
    }
    let input = read_input(io::stdin().lock());
    let Some(turn) = turn_end(args, &input, |name| std::env::var_os(name)) else {
        return ExitCode::SUCCESS;
    };
    match verdict(turn) {
        Some(Outcome::Continue { message, .. }) => {
            eprintln!("{message}");
            ExitCode::from(WAKE_EXIT)
        }
        _ => ExitCode::SUCCESS,
    }
}

/// The hook's input, read to its end, so the app never blocks writing it. An app can hand the hook a
/// non-blocking standard input whose data arrives a moment later, so a read that would block is tried
/// again for a while.
fn read_input(mut stdin: impl Read) -> Vec<u8> {
    let mut input = Vec::new();
    let deadline = Instant::now() + INPUT_WAIT;
    loop {
        match stdin.read_to_end(&mut input) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(INPUT_RETRY);
            }
            // Input that can't be read further leaves what arrived, which is all there is to act on.
            Ok(_) | Err(_) => return input,
        }
    }
}

/// The parts of the hook's input that the daemon uses.
#[derive(Deserialize)]
struct Input {
    session_id: String,
    transcript_path: Option<String>,
    cwd: Option<String>,
}

/// The turn end for the daemon, or `None` when there is nothing to do: the arguments name no hook, the
/// input names no session, or the session's environment bypasses the saved login. `var` reads the
/// environment.
fn turn_end(args: &[String], input: &[u8], var: impl Fn(&str) -> Option<OsString>) -> Option<TurnEnded> {
    let [app, event] = args else {
        return None;
    };
    let app: App = app.parse().ok()?;
    let event = HookEvent::parse(app, event)?;
    // The remote config's own hooks run with `CLAUDE_CONFIG_DIR` set on purpose.
    if !event.is_remote()
        && session::hook::bypasses_saved_login(app, |name| var(name).is_some_and(|value| !value.is_empty()))
    {
        return None;
    }
    let Input {
        session_id,
        transcript_path,
        cwd,
    } = serde_json::from_slice(input).ok()?;
    let text = |name| var(name).and_then(|value| value.into_string().ok());
    let headless = session::hook::is_headless(text(session::hook::ENTRYPOINT_VAR).as_deref());
    Some(TurnEnded {
        app: app.into(),
        session: Session {
            id: session_id,
            transcript_path,
            cwd,
        },
        outcome: if event.hit_limit() {
            TurnOutcome::UsageLimit
        } else {
            TurnOutcome::Completed
        },
        waits: event.waits(app, headless),
        app_pid: text(session::hook::APP_PID_VAR).and_then(|pid| pid.parse().ok()),
        environment: None,
        remote: event.is_remote(),
    })
}

/// The daemon's verdict, or `None` when no daemon answers, or one that can't take the request.
fn verdict(turn: TurnEnded) -> Option<Outcome> {
    let env = hotswap_adapters::Env::from_process().ok()?;
    let reply = crate::client::Client::new(&env)
        .call_if_running(&Request::SessionTurnEnded(turn))
        .ok()??;
    Some(reply.outcome)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use hotswap_protocol::accounts as api;

    use super::*;

    const INPUT: &[u8] =
        br#"{"session_id":"s1","transcript_path":"/t/s1.jsonl","cwd":"/src","hook_event_name":"Stop"}"#;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| (*arg).to_owned()).collect()
    }

    fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        move |name| {
            vars.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn the_turn_end_carries_the_input_and_the_session_environment() {
        let vars = env(&[("CLAUDE_CODE_ENTRYPOINT", "cli"), ("CLAUDE_PID", "4242")]);
        let turn = turn_end(&args(&["claude-code", "stop-failure"]), INPUT, vars).unwrap();
        assert_eq!(
            turn,
            TurnEnded {
                app: api::App::ClaudeCode,
                session: Session {
                    id: "s1".into(),
                    transcript_path: Some("/t/s1.jsonl".into()),
                    cwd: Some("/src".into()),
                },
                outcome: TurnOutcome::UsageLimit,
                waits: true,
                app_pid: Some(4242),
                environment: None,
                remote: false,
            }
        );
    }

    #[test]
    fn the_remote_configs_hooks_report_a_remote_turn_that_does_not_wait() {
        let vars = env(&[("CLAUDE_CONFIG_DIR", "/data/claude-remote")]);
        let failure = turn_end(&args(&["claude-code", "remote-stop-failure"]), INPUT, &vars).unwrap();
        assert!(failure.remote);
        assert!(!failure.waits);
        assert_eq!(failure.outcome, TurnOutcome::UsageLimit);
        let stop = turn_end(&args(&["claude-code", "remote-stop"]), INPUT, &vars).unwrap();
        assert_eq!((stop.remote, stop.outcome), (true, TurnOutcome::Completed));
        assert!(turn_end(&args(&["claude-code", "stop"]), INPUT, &vars).is_none());
    }

    #[test]
    fn only_the_installed_hooks_make_a_turn_end() {
        for (list, outcome) in [
            (["claude-code", "stop"], Some(TurnOutcome::Completed)),
            (["claude-code", "stop-failure"], Some(TurnOutcome::UsageLimit)),
            (["codex", "stop"], Some(TurnOutcome::Completed)),
            (["codex", "stop-failure"], None),
            (["claude-desktop", "stop"], None),
            (["claude-code", "Stop"], None),
            (["nonsense", "stop"], None),
        ] {
            let made = turn_end(&args(&list), INPUT, env(&[])).map(|turn| turn.outcome);
            assert_eq!(made, outcome, "{list:?}");
        }
        assert!(turn_end(&args(&["claude-code", "stop", "--odd"]), INPUT, env(&[])).is_none());
        assert!(turn_end(&args(&[]), INPUT, env(&[])).is_none());
    }

    #[test]
    fn a_headless_failure_and_a_codex_turn_do_not_wait_for_their_verdict() {
        let waits = |list: [&str; 2], vars: &[(&str, &str)]| turn_end(&args(&list), INPUT, env(vars)).unwrap().waits;
        let headless = [("CLAUDE_CODE_ENTRYPOINT", "sdk-cli")];
        assert!(!waits(["claude-code", "stop-failure"], &headless));
        assert!(waits(["claude-code", "stop-failure"], &[]));
        assert!(waits(["claude-code", "stop"], &headless));
        assert!(!waits(["codex", "stop"], &[]));
    }

    #[test]
    fn a_session_that_bypasses_the_saved_login_makes_no_turn_end() {
        let hook = args(&["claude-code", "stop"]);
        assert!(turn_end(&hook, INPUT, env(&[("ANTHROPIC_API_KEY", "sk")])).is_none());
        assert!(turn_end(&hook, INPUT, env(&[("ANTHROPIC_API_KEY", "")])).is_some());
    }

    #[test]
    fn input_without_a_session_makes_no_turn_end() {
        let hook = args(&["claude-code", "stop"]);
        assert!(turn_end(&hook, b"", env(&[])).is_none());
        assert!(turn_end(&hook, b"{\"cwd\":\"/src\"}", env(&[])).is_none());
        assert!(turn_end(&hook, b"{\"session_id\":", env(&[])).is_none());
    }

    /// A standard input that has nothing to read a few times before its data arrives.
    struct LateInput(VecDeque<io::Result<Vec<u8>>>);

    impl Read for LateInput {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.pop_front() {
                None => Ok(0),
                Some(Ok(bytes)) => {
                    buf[..bytes.len()].copy_from_slice(&bytes);
                    Ok(bytes.len())
                }
                Some(Err(error)) => Err(error),
            }
        }
    }

    #[test]
    fn input_that_arrives_late_on_a_non_blocking_input_is_read_to_its_end() {
        let would_block = || Err(io::Error::from(io::ErrorKind::WouldBlock));
        let stdin = LateInput(VecDeque::from([
            would_block(),
            Ok(b"{\"session".to_vec()),
            would_block(),
            would_block(),
            Ok(b"_id\":\"s1\"}".to_vec()),
        ]));
        assert_eq!(read_input(stdin), b"{\"session_id\":\"s1\"}");
    }

    #[test]
    fn input_that_fails_keeps_what_arrived() {
        let stdin = LateInput(VecDeque::from([
            Ok(b"{}".to_vec()),
            Err(io::Error::from(io::ErrorKind::BrokenPipe)),
        ]));
        assert_eq!(read_input(stdin), b"{}");
    }
}
