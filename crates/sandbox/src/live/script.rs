//! Scenario scripts: one control command per line, plus `sleep` and `expect` lines. A fresh sandbox runs
//! the script and stops at the first expectation that fails, showing what it expected and what it found.
//!
//! ```text
//! # comment
//! account add anthropic work
//! session fail s1
//! expect exit 2
//! expect wake contains personal
//! expect log contains work -> personal
//! expect list contains switched to
//! expect codex-calls contains queue --thread t1
//! expect desktop work
//! sleep 1.5
//! ```
//!
//! `expect log`, `expect list`, and `expect codex-calls` wait for their text, checking every 200 ms for up
//! to 30 seconds, because the daemon may act after it answers. They pass as soon as the text shows up, so a
//! scenario needs no sleeps to wait for the daemon and stays quick on a busy machine.
//!
//! `expect desktop <name>` checks that the desktop app's files hold the login it made when it signed in to
//! that account: the same `oauth:` entries, byte for byte, and its claude.ai session. `expect desktop none`
//! checks that they hold no login.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use super::commands::{self, HookRun};
use super::root::Root;
use super::{SandboxError, io_error, setup};

/// How many of the log's last lines a failed `expect log` shows.
const LOG_TAIL_LINES: usize = 15;

/// How long a `log`, `list`, or `codex-calls` expectation waits to come true. Generous, because it only
/// runs out when the expectation fails.
const EXPECT_WAIT: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_millis(200);

/// Runs the scenario in a new sandbox, which goes when it ends unless `keep` is set. Returns whether every
/// expectation held.
pub fn run_file(path: &Path, dir: Option<PathBuf>, keep: bool) -> Result<bool, SandboxError> {
    let script = fs::read_to_string(path).map_err(io_error(format!("read {}", path.display())))?;
    let sandbox = Teardown {
        root: Some(setup::up(dir)?),
        keep,
    };
    let root = sandbox.root()?;
    println!("{}: sandbox at {}", path.display(), root.path().display());
    let mut last_hook = None;
    for (index, line) in script.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        println!("> {line}");
        if let Err(failure) = step(root, line, &mut last_hook) {
            println!("\nFAILED at {}:{}: {line}\n{failure}", path.display(), index + 1);
            return Ok(false);
        }
    }
    println!("{}: passed", path.display());
    Ok(true)
}

/// Stops the sandbox however the run ends, and removes it unless asked to keep it.
struct Teardown {
    root: Option<Root>,
    keep: bool,
}

impl Teardown {
    fn root(&self) -> Result<&Root, SandboxError> {
        self.root
            .as_ref()
            .ok_or_else(|| SandboxError::Failed("the sandbox is gone".into()))
    }
}

impl Drop for Teardown {
    fn drop(&mut self) {
        if let Some(root) = self.root.take()
            && let Err(error) = setup::down(root, !self.keep)
        {
            eprintln!("sandbox: {error}");
        }
    }
}

/// Runs one line. A failure says what was expected and what was found.
fn step(root: &Root, line: &str, last_hook: &mut Option<HookRun>) -> Result<(), String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    match words.as_slice() {
        ["sleep", seconds] => {
            let seconds: f64 = seconds
                .parse()
                .map_err(|_| format!("`{seconds}` isn't a number of seconds"))?;
            thread::sleep(Duration::from_secs_f64(seconds));
            Ok(())
        }
        ["expect", ..] => expect(root, line, last_hook.as_ref()),
        _ => {
            let args: Vec<String> = words.iter().map(|&word| word.to_owned()).collect();
            let outcome = commands::execute(root, &args).map_err(|error| error.to_string())?;
            for text in outcome.text.lines() {
                println!("  {text}");
            }
            if outcome.hook.is_some() {
                *last_hook = outcome.hook;
            }
            Ok(())
        }
    }
}

fn expect(root: &Root, line: &str, last_hook: Option<&HookRun>) -> Result<(), String> {
    let rest = line.trim_start_matches("expect").trim_start();
    let (subject, wanted) = rest
        .split_once(" contains ")
        .map_or((rest, None), |(subject, text)| (subject.trim(), Some(text.trim())));
    let no_hook = || String::from("  no session or codex command ran a hook yet");
    match (subject.split_whitespace().collect::<Vec<_>>().as_slice(), wanted) {
        (["exit", code], None) => {
            let hook = last_hook.ok_or_else(no_hook)?;
            let wanted: i32 = code.parse().map_err(|_| format!("`{code}` isn't an exit code"))?;
            if hook.code == Some(wanted) {
                Ok(())
            } else {
                Err(format!("  expected exit {wanted}\n  found    {}", describe_exit(hook)))
            }
        }
        (["wake"], Some(text)) => {
            let hook = last_hook.ok_or_else(no_hook)?;
            if hook.wake.contains(text) {
                Ok(())
            } else {
                Err(format!(
                    "  expected a wake containing: {text}\n  found: {}",
                    or_none(&hook.wake)
                ))
            }
        }
        (["log"], Some(text)) => {
            eventually(text, || fs::read_to_string(root.log()).unwrap_or_default()).map_err(|log| {
                let tail: Vec<&str> = log.lines().rev().take(LOG_TAIL_LINES).collect();
                let tail: Vec<&str> = tail.into_iter().rev().collect();
                format!(
                    "  expected the log to contain: {text}\n  its last lines:\n    {}",
                    tail.join("\n    ")
                )
            })
        }
        (["codex-calls"], Some(text)) => {
            eventually(text, || fs::read_to_string(root.codex_calls()).unwrap_or_default()).map_err(|calls| {
                format!(
                    "  expected the codex stand-in to have run: {text}\n  it ran:\n    {}",
                    calls.trim().replace('\n', "\n    ")
                )
            })
        }
        (["desktop", name], None) => expect_desktop(root, name),
        (["list"], Some(text)) => eventually(text, || {
            commands::execute(root, &["list".to_owned()]).map_or_else(|error| error.to_string(), |outcome| outcome.text)
        })
        .map_err(|list| {
            format!(
                "  expected the list to contain: {text}\n  the list:\n    {}",
                list.trim().replace('\n', "\n    ")
            )
        }),
        _ => Err(String::from(
            "  an expectation is `expect exit <code>`, `expect desktop <name|none>`, or \
             `expect <wake|log|list|codex-calls> contains <text>`",
        )),
    }
}

/// Checks the desktop app's login against the one it made signing in to `name`, or that it has none.
fn expect_desktop(root: &Root, name: &str) -> Result<(), String> {
    let homes = root.app_homes();
    let (entries, chat) = (homes.claude_desktop_entries(), homes.claude_desktop_chat());
    if name == "none" {
        return if entries.is_empty() && chat.is_none() {
            Ok(())
        } else {
            Err(format!(
                "  expected no desktop login\n  found {} oauth: entries and the chat session of {}",
                entries.len(),
                chat.as_deref().unwrap_or("nobody")
            ))
        };
    }
    let signed_in = fs::read(root.desktop_logins().join(format!("{name}.json")))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes).ok())
        .ok_or_else(|| format!("  the desktop app never signed in to {name} here"))?;
    if chat.as_deref() != Some(name) {
        return Err(format!(
            "  expected the desktop app's chat session of {name}\n  found {}",
            chat.as_deref().unwrap_or("none")
        ));
    }
    if entries != signed_in {
        return Err(format!(
            "  expected the oauth: entries {name}'s sign-in wrote, byte for byte\n  found other entries: {}",
            entries.keys().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}

/// Reads until the text shows up, for up to `EXPECT_WAIT`. Returns the last reading when it doesn't.
fn eventually(text: &str, mut read: impl FnMut() -> String) -> Result<(), String> {
    let deadline = Instant::now() + EXPECT_WAIT;
    loop {
        let found = read();
        if found.contains(text) {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(found);
        }
        thread::sleep(RETRY);
    }
}

fn describe_exit(hook: &HookRun) -> String {
    let code = hook
        .code
        .map_or_else(|| String::from("by a signal"), |code| format!("exit {code}"));
    format!(
        "{code} after {:.1}s, wake: {}",
        hook.took.as_secs_f64(),
        or_none(&hook.wake)
    )
}

fn or_none(text: &str) -> &str {
    if text.is_empty() { "(none)" } else { text }
}
