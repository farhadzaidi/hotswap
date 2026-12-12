//! Running `claude` for remote, on either config, with the environment the daemon gives it.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use hotswap_core::paths::CLAUDE_PROGRAM;
use hotswap_core::remote::command::ClaudeCommand;
use hotswap_engine::ports::{ClaudeCli, PortError};

use crate::blocking;
use crate::command::{ProgramSearch, program_to_run};

/// How long the output gets to finish after `claude` exits. A background process that `claude` started can
/// hold its pipes open for hours, so what came by then is all there is.
const OUTPUT_GRACE: Duration = Duration::from_millis(500);

/// `claude`, as the daemon's `PATH` finds it.
pub struct ClaudeProgram {
    /// Where to look for it. It runs from where the lookup finds it, so a `claude.cmd` on Windows runs,
    /// which starting the bare name wouldn't find; looking each time sees one installed since.
    search: ProgramSearch,
}

impl ClaudeProgram {
    pub fn new(search: ProgramSearch) -> Self {
        Self { search }
    }
}

impl ClaudeCli for ClaudeProgram {
    async fn run(&self, command: &ClaudeCommand) -> Result<String, PortError> {
        let command = command.clone();
        let program = program_to_run(Path::new(CLAUDE_PROGRAM), &self.search);
        blocking(move || {
            let mut process = Command::new(program);
            process
                .args(&command.args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(folder) = &command.folder {
                process.current_dir(folder);
            }
            for name in &command.unset {
                process.env_remove(name);
            }
            for (name, value) in &command.set {
                process.env(name, value);
            }
            let mut child = process
                .spawn()
                .map_err(|error| PortError::new(format!("couldn't run {CLAUDE_PROGRAM}: {error}")))?;
            let stdout = child.stdout.take().map(collect);
            let stderr = child.stderr.take().map(collect);
            let status = child
                .wait()
                .map_err(|error| PortError::new(format!("couldn't wait for {CLAUDE_PROGRAM}: {error}")))?;
            let stdout = stdout.map(Collected::finish).unwrap_or_default();
            let stderr = stderr.map(Collected::finish).unwrap_or_default();
            if status.success() {
                return Ok(stdout);
            }
            // The arguments hold the orchestrator's job and messages, so only the subcommand or first flag is
            // named.
            let what = command.args.first().map_or("", String::as_str);
            let last = stderr
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_owned();
            Err(PortError::new(format!(
                "{CLAUDE_PROGRAM} {what} exited with {status}: {last}"
            )))
        })
        .await
    }
}

/// A pipe read on a thread of its own, so a process that keeps it open can't hold up the command.
struct Collected {
    read: Arc<Mutex<Vec<u8>>>,
    done: Receiver<()>,
}

/// How much of a pipe's output one read takes.
const READ_CHUNK_BYTES: usize = 4096;

fn collect(mut pipe: impl Read + Send + 'static) -> Collected {
    let read = Arc::new(Mutex::new(Vec::new()));
    let (sender, done) = mpsc::channel();
    let buffer = Arc::clone(&read);
    thread::spawn(move || {
        let mut chunk = [0_u8; READ_CHUNK_BYTES];
        while let Ok(count @ 1..) = pipe.read(&mut chunk) {
            if let Ok(mut buffer) = buffer.lock() {
                buffer.extend_from_slice(&chunk[..count]);
            }
        }
        let _ = sender.send(());
    });
    Collected { read, done }
}

impl Collected {
    /// What came through the pipe, once it closed or the grace ran out.
    fn finish(self) -> String {
        let _ = self.done.recv_timeout(OUTPUT_GRACE);
        self.read
            .lock()
            .map(|read| String::from_utf8_lossy(&read).into_owned())
            .unwrap_or_default()
    }
}
