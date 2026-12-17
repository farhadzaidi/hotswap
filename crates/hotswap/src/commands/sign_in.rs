//! Signing in. The app's own sign-in needs the terminal and the browser, so it runs in this process,
//! between `sign_in.begin`, which has the daemon save the outgoing login and name the step, and
//! `sign_in.finish`, which has it save the new login. No login passes through this process, and the daemon
//! decides everything but how the step runs, as it does for a host.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use hotswap_adapters::{Env, ProgramSearch, find_command, interrupt};
use hotswap_core::model::App;
use hotswap_core::output::{command_not_installed, messages};
use hotswap_core::settings::Paths;
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::{Environment, Request};
use hotswap_protocol::sign_in::{RunCommand, SignInStep};
use thiserror::Error;

use crate::client::{Client, ClientError, Reply};
use crate::local;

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
/// this command runs the app, which the daemon checks the app's setup against, and `env` is where this
/// process looks up the command.
///
/// # Errors
///
/// Returns an error when the daemon can't be reached or refuses, or the app's sign-in fails.
pub fn run(client: &Client, app: App, environment: Environment, env: &Env) -> Result<Reply, SignInError> {
    let started = client.call(&Request::SignInBegin {
        app: app.into(),
        environment: Some(environment),
    })?;
    let Outcome::SignInStarted { sign_in, step, .. } = &started.outcome else {
        return Err(SignInError::UnknownStep);
    };
    let sign_in = sign_in.clone();
    let outcome = match step {
        SignInStep::Run(command) => run_interactive(app, command, env),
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

/// Older daemons named their own Codex executable. Use the same local lookup as the installation
/// check, including when the daemon runs with a different PATH.
fn sign_in_program(app: App, program: &str, paths: &Paths, search: &ProgramSearch) -> Result<PathBuf, SignInError> {
    if app.command() != Some(program) && !(app == App::Codex && Path::new(program).is_absolute()) {
        return Err(SignInError::UnknownStep);
    }
    find_command(app, paths, search)
        .ok_or_else(|| command_not_installed(app).map_or(SignInError::UnknownStep, SignInError::NotInstalled))
}

/// Runs the command in this terminal and waits for it to succeed. Ctrl-C ends the command, and this
/// process lives on to cancel the sign-in.
fn run_interactive(app: App, command: &RunCommand, env: &Env) -> Result<(), SignInError> {
    let paths = local::settings(env).map(|settings| settings.paths).unwrap_or_default();
    let to_run = sign_in_program(app, &command.program, &paths, &env.program_search())?;
    let program = app.command().ok_or(SignInError::UnknownStep)?.to_owned();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn program_in(folder: &Path, name: &str) -> PathBuf {
        let path = folder.join(name).with_extension(std::env::consts::EXE_EXTENSION);
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    #[test]
    fn codex_login_tries_the_configured_program_then_path_then_the_desktop_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let configured = program_in(dir.path(), "configured");
        let bin = dir.path().join("bin");
        let on_path = program_in(&bin, "codex");
        let app = dir.path().join("ChatGPT.app");
        let bundled = program_in(
            &app.join("Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS"),
            "codex",
        );
        let paths = Paths {
            codex: Some(configured.clone()),
            codex_app: Some(app),
            ..Default::default()
        };
        let search = ProgramSearch {
            path: Some(bin.into_os_string()),
            pathext: Some(".exe".into()),
        };
        let choose = |name: &str| sign_in_program(App::Codex, name, &paths, &search);

        assert_eq!(choose("codex").unwrap(), configured);
        assert_eq!(choose(on_path.to_str().unwrap()).unwrap(), configured);
        std::fs::remove_file(configured).unwrap();
        assert_eq!(choose("codex").unwrap(), on_path);
        std::fs::remove_file(on_path).unwrap();
        assert_eq!(choose("codex").unwrap(), bundled);
        std::fs::remove_file(bundled).unwrap();
        assert!(matches!(choose("codex"), Err(SignInError::NotInstalled(_))));
        assert!(matches!(choose("claude"), Err(SignInError::UnknownStep)));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_may_not_be_run_is_not_the_sign_in_program() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("codex");
        std::fs::write(&plain, "").unwrap();
        let paths = Paths {
            codex: Some(plain),
            codex_app: Some(dir.path().join("missing")),
            ..Default::default()
        };
        let result = sign_in_program(App::Codex, "codex", &paths, &ProgramSearch::default());
        assert!(matches!(result, Err(SignInError::NotInstalled(_))));
    }
}
