//! Signing in. The app's own sign-in needs the terminal and the browser, so it runs in this process,
//! between `sign_in.begin`, which has the daemon save the outgoing login and name the step, and
//! `sign_in.finish`, which has it save the new login. No login passes through this process, and the daemon
//! decides everything but how the step runs, as it does for a host.

use std::io;
use std::path::Path;
use std::process::Command;

use hotswap_adapters::{ProgramSearch, interrupt, program_to_run};
use hotswap_core::model::App;
use hotswap_core::output::{command_not_installed, messages};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::{Environment, Request};
use hotswap_protocol::sign_in::{RunCommand, SignInStep};
use thiserror::Error;

use crate::client::{Client, ClientError, Reply};

#[derive(Debug, Error)]
pub enum SignInError {
    #[error(transparent)]
    Client(#[from] ClientError),
    /// The daemon asked for a sign-in step this build doesn't know, so it is another build.
    #[error("{}", messages::daemon_other_version())]
    UnknownStep,
    /// The app's command isn't there to run, so the app isn't installed here; the app's absence line.
    #[error("{0}")]
    NotInstalled(String),
    #[error("couldn't run {program}: {source}")]
    Run {
        program: String,
        #[source]
        source: io::Error,
    },
    /// The app's sign-in exited with a failure, so the daemon was told to save nothing.
    #[error("the {program} sign-in didn't finish, so nothing was saved; try again with hotswap {app} login")]
    Failed { program: String, app: App },
}

/// Signs in to another account for `app`, and returns the daemon's last result. `environment` is where
/// this command runs the app, which the daemon checks the app's setup against, and `search` is where it
/// finds the program the daemon names.
///
/// # Errors
///
/// Returns an error when the daemon can't be reached or refuses, or the app's sign-in fails.
pub fn run(client: &Client, app: App, environment: Environment, search: &ProgramSearch) -> Result<Reply, SignInError> {
    let started = client.call(&Request::SignInBegin {
        app: app.into(),
        environment: Some(environment),
    })?;
    let Outcome::SignInStarted { sign_in, step, .. } = &started.outcome else {
        return Err(SignInError::UnknownStep);
    };
    let sign_in = sign_in.clone();
    let outcome = match step {
        SignInStep::Run(command) => run_interactive(app, command, search),
        // The desktop app signs in in the app, and the result says how to save the account after.
        SignInStep::InApp => return Ok(started),
        SignInStep::Other => Err(SignInError::UnknownStep),
    };
    if let Err(error) = outcome {
        // The step's failure is what to report. A cancel that doesn't reach the daemon leaves the sign-in
        // open only until it expires, the next sign-in, or the daemon stops.
        let _ = client.call(&Request::SignInCancel { sign_in });
        return Err(error);
    }
    Ok(client.call(&Request::SignInFinish { sign_in })?)
}

/// Runs the command in this terminal and waits for it to succeed. Ctrl-C ends the command, and this
/// process lives on to cancel the sign-in.
///
/// The daemon names the command, found on its own `PATH`, and this process runs it from where the person's
/// finds it, so a `.cmd` found through `PATHEXT` runs too. The command line refused an app whose command it
/// couldn't find, but only running it tells for sure that the program the daemon named is there.
fn run_interactive(app: App, command: &RunCommand, search: &ProgramSearch) -> Result<(), SignInError> {
    let program = program_name(Path::new(&command.program));
    let to_run = program_to_run(Path::new(&command.program), search);
    let status = interrupt::outlast(|| {
        Command::new(&to_run)
            .args(&command.args)
            .envs(&command.add_env)
            .status()
    });
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(_) => Err(SignInError::Failed { program, app }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => match command_not_installed(app) {
            Some(line) => Err(SignInError::NotInstalled(line)),
            None => Err(SignInError::Run { program, source: error }),
        },
        Err(source) => Err(SignInError::Run { program, source }),
    }
}

/// The program's name without its folder or extension, as the messages name it.
fn program_name(program: &Path) -> String {
    program.file_stem().map_or_else(
        || program.display().to_string(),
        |stem| stem.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_name_the_program_without_its_folder() {
        assert_eq!(program_name(Path::new("/opt/codex/bin/codex")), "codex");
        assert_eq!(program_name(Path::new("claude")), "claude");
    }
}
