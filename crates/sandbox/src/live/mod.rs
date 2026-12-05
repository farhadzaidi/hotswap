//! The live sandbox: the real `hotswap` binary and daemon in a throwaway home, with fake Anthropic and
//! OpenAI servers and stand-ins for `claude` and `codex`.
//!
//! Its guards keep everything away from the real machine: the throwaway `HOME`, `HOTSWAP_HOME`, and
//! `CODEX_HOME`; settings that keep password-store items in files, send every service call to the fake
//! servers, and never type into a terminal; app paths where no app is; `install --no-service`; and
//! sessions run with no terminal input or output. Every process gets only the sandbox's environment.
//!
//! The same binary plays the stand-ins: run as `claude`, `codex`, or `hotswap` from the sandbox's
//! `bin` folder, it acts as that program (see [`stand_in`]).

mod commands;
mod remote;
mod root;
mod script;
mod setup;
mod stand_in;

use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use hotswap_protocol::frame::{read_frame, write_frame};
use hotswap_protocol::hello::{API_VERSION, ClientHello, ClientInfo};
use hotswap_protocol::reply::{DaemonMessage, Outcome};
use hotswap_protocol::request::Request;
use thiserror::Error;

pub use self::root::ROOT_VAR;
use self::root::Root;

#[derive(Debug, Error)]
enum SandboxError {
    /// The command was used wrongly; the message says how to use it.
    #[error("{0}")]
    Usage(String),
    #[error("couldn't {what}: {source}")]
    Io {
        what: String,
        #[source]
        source: io::Error,
    },
    #[error("{0}")]
    Failed(String),
}

/// The option that names the sandbox, and the command that runs its fake services.
const DIR_OPTION: &str = "--dir";
const SERVE_COMMAND: &str = "serve";

fn io_error(what: impl Into<String>) -> impl FnOnce(io::Error) -> SandboxError {
    let what = what.into();
    move |source| SandboxError::Io { what, source }
}

const USAGE: &str = "\
usage: sandbox [--dir <root>] <command>

  up [--dir <root>]                     start a sandbox (in /tmp/hs-XXXXXX by default)
  down [--rm]                           stop its daemon and servers; --rm deletes it
  status                                where everything is, the fake accounts, the active logins
  shell                                 your $SHELL inside the sandbox
  exec <program> [args]                 a program inside the sandbox, as it would run in shell
  run <scenario> [--keep]               a fresh sandbox runs the scenario, then goes

  account add <anthropic|openai> <name> [--email <email>]
  usage <name> [5h=<percent>] [wk=<percent>] [--reset <minutes>]
  rate-limit <name> <seconds>           usage calls get a 429 for that long
  reject <name>                         every call with the account's tokens gets a 401
  resets <name> [<id>:<type>[:<count>[:<reason>]]]...
                                        the account's banked resets, such as g1:full g2:session:3:cooldown
  login-as <name>                       whom `claude auth login` and `codex login` sign in to
  signin <app> <name>                   the app signs in to the account by itself
  signout <app>                         the app signs out by itself; the desktop app's chat does
  session start <id> [--headless --starter <id>]
  session turn-end <id> [--note]        a Claude Code turn ends; --note: on a usage-limit note
  session fail <id>                     a Claude Code turn fails at a usage limit
  session end <id>                      a headless session's process exits
  codex turn-end <thread> [--limit]     a Codex turn ends; --limit: at a usage limit
  codex limit <thread>                  a Codex turn fails at a usage limit, which runs no hook
  list [args]                           hotswap list
  hotswap <args>                        any hotswap command
  log [-f]                              hotswap's log

The sandbox is the one --dir names, else $HOTSWAP_SANDBOX, else the last one started with up.";

/// Runs the sandbox tool, or the stand-in the binary was run as.
pub fn main() -> ExitCode {
    let mut args = std::env::args_os();
    let program = args.next().map(PathBuf::from).unwrap_or_default();
    let args: Vec<String> = args.map(|arg| arg.to_string_lossy().into_owned()).collect();
    if let Some(code) = stand_in::run_as(&program, &args) {
        return code;
    }
    match run(args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("sandbox: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(mut args: Vec<String>) -> Result<ExitCode, SandboxError> {
    let dir = take_option(&mut args, DIR_OPTION)?.map(PathBuf::from);
    let Some(command) = args.first().cloned() else {
        println!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };
    let rest = &args[1..];
    match command.as_str() {
        "help" | "--help" | "-h" => println!("{USAGE}"),
        "up" => {
            let sandbox = setup::up(dir)?;
            sandbox.point_here()?;
            print!("{}", setup::describe(&sandbox));
            println!("\nUse it from here with `sandbox ...`, or start a shell in it with `sandbox shell`.");
        }
        SERVE_COMMAND => return setup::serve(&Root::find(dir)?).map(|()| ExitCode::SUCCESS),
        "down" => setup::down(Root::find(dir)?, flag(rest, "--rm"))?,
        "status" => print!("{}", setup::describe(&Root::find(dir)?)),
        "shell" => return setup::shell(&Root::find(dir)?),
        "exec" => {
            let [program, args @ ..] = rest else {
                return Err(SandboxError::Usage("usage: sandbox exec <program> [args]".into()));
            };
            return Err(setup::exec(&Root::find(dir)?, program, args));
        }
        "run" => {
            let [file, options @ ..] = rest else {
                return Err(SandboxError::Usage("usage: sandbox run <scenario> [--keep]".into()));
            };
            let passed = script::run_file(Path::new(file), dir, flag(options, "--keep"))?;
            return Ok(if passed { ExitCode::SUCCESS } else { ExitCode::FAILURE });
        }
        _ => {
            let sandbox = Root::find(dir)?;
            let outcome = commands::execute(&sandbox, &args)?;
            print!("{}", outcome.text);
            return Ok(outcome.exit_code());
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// An empty sandbox folder, for a test that runs a stand-in by itself: the stand-ins run in it, and the
/// folder goes when this is dropped.
pub struct Throwaway(Root);

impl Throwaway {
    /// A new folder under `/tmp`.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder can't be made.
    pub fn new() -> io::Result<Self> {
        Root::create(None)
            .map(Self)
            .map_err(|error| io::Error::other(error.to_string()))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// The sandbox's `HOME`, where the stand-ins keep Claude Code's files.
    pub fn home(&self) -> PathBuf {
        self.0.home()
    }
}

impl Drop for Throwaway {
    fn drop(&mut self) {
        let _ = self.0.clone().remove();
    }
}

/// Runs until a signal ends the process, as the long-running programs the sandbox stands in for do.
fn until_stopped() -> ! {
    loop {
        // A park can end for no reason; only the signal ends the process.
        std::thread::park();
    }
}

/// Asks the daemon on `socket` to stop, speaking the API as any client does, and gives it `wait` to
/// answer. Returns whether it said it is shutting down.
pub fn ask_daemon_to_stop(socket: &Path, wait: Duration) -> bool {
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(wait));
    let hello = ClientHello {
        api_version: API_VERSION,
        client: ClientInfo {
            name: String::from("sandbox"),
            version: String::from(env!("CARGO_PKG_VERSION")),
        },
    };
    write_frame(&mut stream, &hello).is_ok()
        && write_frame(&mut stream, &Request::DaemonShutdown).is_ok()
        && matches!(read_frame(&mut stream), Ok(DaemonMessage::Hello(_)))
        && matches!(
            read_frame(&mut stream),
            Ok(DaemonMessage::Result {
                result: Outcome::ShuttingDown
            })
        )
}

/// Removes `--name <value>` from the arguments and returns the value.
fn take_option(args: &mut Vec<String>, name: &str) -> Result<Option<String>, SandboxError> {
    let Some(at) = args.iter().position(|arg| arg == name) else {
        return Ok(None);
    };
    if at + 1 >= args.len() {
        return Err(SandboxError::Usage(format!("{name} needs a value")));
    }
    let value = args.remove(at + 1);
    args.remove(at);
    Ok(Some(value))
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
}
