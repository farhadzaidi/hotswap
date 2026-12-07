//! The remote commands. Each is a client like any other: the daemon decides and does the work, and this
//! process prints what it answered. Two things run here because they need the person's terminal: setup's
//! question and its browser sign-in, and `remote attach`, which becomes `claude attach` in this terminal.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use std::process::Command;

use hotswap_adapters::{AttachFiles, Env, ProgramSearch, interrupt, program_to_run};
use hotswap_core::output::Printout;
use hotswap_core::output::remote::{self as text, ShellHook, SignInEnd};
use hotswap_core::output::style::Style;
use hotswap_core::remote::attach::Shell;
use hotswap_protocol::error::ErrorCode;
use hotswap_protocol::remote::{ClaudeCommand, RemoteSignIn};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use thiserror::Error;

use crate::cli::RemoteAction;
use crate::client::{Client, ClientError};
use crate::output::{self, Failed, Format};

#[derive(Debug, Error)]
enum RemoteError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error(transparent)]
    Output(#[from] Failed),
    #[error("the daemon answered with something this hotswap doesn't know; restart it with hotswap install")]
    Unexpected,
    #[error("couldn't run claude: {0}")]
    Run(#[source] io::Error),
}

/// What the command's terminal and shell are: colors, the shell hook, and where programs are found.
struct Here {
    style: Style,
    hook: ShellHook,
    search: ProgramSearch,
}

impl Here {
    fn new(env: &Env) -> Self {
        Self {
            style: Format::for_stdout().style,
            hook: output::shell_hook(),
            search: env.program_search(),
        }
    }
}

/// Runs a remote command and prints its result. A command that failed, or a session that didn't move,
/// fails it after its lines are printed.
///
/// # Errors
///
/// Returns why the command failed, as its report: a refusal's, or one made of the error's message.
pub fn run(client: &Client, action: RemoteAction, env: &Env) -> Result<(), Failed> {
    let here = Here::new(env);
    let style = here.style;
    run_action(client, action, env, &here).map_err(|error| match error {
        RemoteError::Output(failed) => failed,
        // Every remote failure reads as a checklist, even one the daemon never answered.
        error => Failed::Report(text::failure(&error.to_string(), style)),
    })
}

fn run_action(client: &Client, action: RemoteAction, env: &Env, here: &Here) -> Result<(), RemoteError> {
    let call = |request: &Request| client.call(request).map_err(|error| refused(error, here.style));
    match action {
        RemoteAction::Status => {
            let Outcome::RemoteStatus { status } = call(&Request::RemoteStatus)?.outcome else {
                return Err(RemoteError::Unexpected);
            };
            output::print_lines(&text::status(&status, here.hook, here.style));
            Ok(())
        }
        RemoteAction::Setup(request) => setup(client, request, here),
        RemoteAction::On(request) => {
            let reply = call(&request)?;
            let title = settings_title(client);
            let Outcome::RemoteMoved {
                sessions,
                orchestrator_started,
            } = reply.outcome
            else {
                return Err(RemoteError::Unexpected);
            };
            let started = orchestrator_started.then_some(title.as_str());
            finish(&text::made_remote(&sessions, started, here.hook, here.style))
        }
        RemoteAction::New { request, folder } => {
            let Outcome::RemoteMoved { sessions, .. } = call(&request)?.outcome else {
                return Err(RemoteError::Unexpected);
            };
            finish(&text::new_session(&sessions, &folder, here.hook, here.style))
        }
        RemoteAction::Off(request) => {
            let reply = call(&request)?;
            let title = settings_title(client);
            let Outcome::RemoteMovedBack { sessions, orchestrator } = reply.outcome else {
                return Err(RemoteError::Unexpected);
            };
            finish(&text::made_local(
                &sessions,
                orchestrator,
                &title,
                here.hook,
                here.style,
            ))
        }
        RemoteAction::Remove(request) => {
            let Outcome::RemoteRemoved { removed } = call(&request)?.outcome else {
                return Err(RemoteError::Unexpected);
            };
            let folder = env.folders.remote_config();
            finish(&text::removed(&removed, &folder.display().to_string(), here.style))
        }
        RemoteAction::Attach(request) => {
            let queued = matches!(request, Request::RemoteAttach { queued: Some(_), .. });
            match call(&request)?.outcome {
                Outcome::RemoteAttach { command: given, .. } => attach(&given, here),
                // Nothing was queued for this terminal: the hook ran at an ordinary prompt.
                Outcome::NothingQueued { message: None } => Ok(()),
                Outcome::NothingQueued { message: Some(line) } => {
                    output::print_lines(&[text::nothing_queued(&line, here.style)]);
                    if queued { Ok(()) } else { Err(Failed::Shown.into()) }
                }
                _ => Err(RemoteError::Unexpected),
            }
        }
    }
}

/// The orchestrator's title, for the lines that name it.
fn settings_title(client: &Client) -> String {
    match client.call(&Request::RemoteStatus).map(|reply| reply.outcome) {
        Ok(Outcome::RemoteStatus { status }) => status.settings.map(|settings| settings.title),
        _ => None,
    }
    .unwrap_or_else(|| hotswap_core::remote::setup::DEFAULT_TITLE.to_owned())
}

/// Setup: asks before an account that isn't a reserve account, runs the sign-in here when the remote
/// config needs one, and always tells the daemon the sign-in ran, so a first setup that didn't sign in
/// leaves nothing behind.
fn setup(client: &Client, mut request: Request, here: &Here) -> Result<(), RemoteError> {
    let reply = match client.call(&request) {
        Err(ClientError::Refused(error)) if error.code == ErrorCode::RemoteAccountNotReserve => {
            let Some(hotswap_protocol::error::ErrorDetails::RemoteAccountNotReserve { account }) = error.details else {
                return Err(Failed::Report(text::refusal(&error, here.style)).into());
            };
            output::print_lines(&text::not_reserve_question(&account, here.style));
            if !confirmed(&text::not_reserve_prompt(&account)) {
                output::print_lines(&[text::NOTHING_CHANGED.to_owned()]);
                return Err(Failed::Shown.into());
            }
            set(&mut request, |confirm, _| *confirm = true);
            client.call(&request).map_err(|error| refused(error, here.style))?
        }
        other => other.map_err(|error| refused(error, here.style))?,
    };
    let Outcome::RemoteSetUp { sign_in, .. } = &reply.outcome else {
        return Err(RemoteError::Unexpected);
    };
    let reply = match sign_in.clone() {
        None => reply,
        Some(sign_in) => sign_in_here(client, &mut request, &sign_in, here)?,
    };
    let Outcome::RemoteSetUp {
        settings,
        mirror,
        account,
        orchestrator,
        ..
    } = &reply.outcome
    else {
        return Err(RemoteError::Unexpected);
    };
    output::print_lines(&text::set_up(
        settings,
        &mirror.kept,
        account.as_ref(),
        orchestrator.as_ref(),
        here.style,
    ));
    Ok(())
}

/// Runs the sign-in in this terminal, then sends setup again with `after_sign_in`.
fn sign_in_here(
    client: &Client,
    request: &mut Request,
    sign_in: &RemoteSignIn,
    here: &Here,
) -> Result<crate::client::Reply, RemoteError> {
    set(request, |_, after| *after = true);
    let end = if io::stdin().is_terminal() {
        output::print(&format!("{}\n", text::sign_in_prompt(&sign_in.account)));
        match interrupt::outlast(|| command(&sign_in.command, here).status()) {
            Err(error) => SignInEnd::CouldNotRun(error.to_string()),
            Ok(status) if !status.success() => SignInEnd::Cancelled(match status.code() {
                Some(code) => format!("exited with code {code}"),
                None => String::from("was stopped"),
            }),
            Ok(_) => SignInEnd::NoLogin,
        }
    } else {
        SignInEnd::NoTerminal
    };
    match client.call(request) {
        Ok(reply) if end != SignInEnd::NoTerminal => Ok(reply),
        Err(ClientError::Refused(error)) if error.code == ErrorCode::RemoteSignInIncomplete => {
            Err(Failed::Report(text::sign_in_failed(&end, &sign_in.account, here.style)).into())
        }
        Ok(_) => Err(Failed::Report(text::sign_in_failed(&end, &sign_in.account, here.style)).into()),
        Err(error) => Err(refused(error, here.style)),
    }
}

/// Sets a setup request's `confirm_unreserved` and `after_sign_in`.
fn set(request: &mut Request, change: impl FnOnce(&mut bool, &mut bool)) {
    if let Request::RemoteSetup {
        confirm_unreserved,
        after_sign_in,
        ..
    } = request
    {
        change(confirm_unreserved, after_sign_in);
    }
}

/// Prints a result's lines, and fails the command after them when a session didn't move.
fn finish(printout: &Printout) -> Result<(), RemoteError> {
    Ok(output::finish(printout)?)
}

/// Asks a yes-or-no question on this terminal. No terminal, Enter, or anything but yes is a no.
fn confirmed(prompt: &str) -> bool {
    if !io::stdin().is_terminal() {
        return false;
    }
    output::print(prompt);
    let _ = io::stdout().flush();
    let mut answer = String::new();
    if io::stdin().lock().read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
}

/// A refusal as its report; any other failure as itself.
fn refused(error: ClientError, style: Style) -> RemoteError {
    match error {
        ClientError::Refused(error) => Failed::Report(text::refusal(&error, style)).into(),
        error => error.into(),
    }
}

/// Shows the session in this terminal: on Unix this process becomes `claude attach`.
fn attach(given: &ClaudeCommand, here: &Here) -> Result<(), RemoteError> {
    run_here(command(given, here))
}

#[cfg(unix)]
fn run_here(mut command: Command) -> Result<(), RemoteError> {
    use std::os::unix::process::CommandExt;
    // `exec` returns only when it failed.
    Err(RemoteError::Run(command.exec()))
}

#[cfg(not(unix))]
fn run_here(mut command: Command) -> Result<(), RemoteError> {
    command.status().map(drop).map_err(RemoteError::Run)
}

/// The `claude` command as the daemon gave it: in its folder, without the variables it removes, with the
/// ones it sets. It runs from where this terminal's `PATH` finds it, so a `claude.cmd` on Windows runs too.
fn command(given: &ClaudeCommand, here: &Here) -> Command {
    let mut command = Command::new(program_to_run(Path::new(&given.program), &here.search));
    command.args(&given.args);
    if let Some(cwd) = &given.cwd {
        command.current_dir(cwd);
    }
    for name in &given.unset_env {
        command.env_remove(name);
    }
    command.envs(&given.set_env);
    command
}

/// `hotswap init <shell>`: the shell hook, naming this binary and the folder the daemon queues attaches in.
pub fn init(shell: Shell, env: &Env) -> String {
    let program = std::env::current_exe().unwrap_or_else(|_| env.install_path());
    shell.hook(&program, AttachFiles::new(&env.folders).folder())
}
