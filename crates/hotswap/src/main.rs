//! The hotswap binary: the commands, the hook client, and the daemon.

mod cli;
mod client;
mod commands;
mod daemon;
mod endpoint;
mod hook;
mod local;
mod output;

use std::fmt::Display;
use std::process::ExitCode;

use cli::{Action, RemoteAction, View};
use commands::{api_endpoint, doctor, install, remote, sign_in};
use hotswap_adapters::service::SystemService;
use hotswap_protocol::request::{Environment, Request};
use output::Failed;
use thiserror::Error;

fn main() -> ExitCode {
    let environment = local::environment();
    let result = match cli::parse(std::env::args_os(), &environment) {
        Ok(Action::Print(text)) => {
            output::print(&text);
            Ok(())
        }
        Ok(Action::Hook(args)) => return hook::run(&args),
        Ok(Action::Daemon) => run_daemon(),
        Ok(Action::Send { request, view }) => send(&request, &view),
        Ok(Action::SignIn(app)) => sign_in(app, environment),
        Ok(Action::Install(options)) => install(options),
        Ok(Action::Uninstall { purge }) => uninstall(purge),
        Ok(Action::Doctor) => doctor(environment),
        Ok(Action::Endpoint { start }) => endpoint(start),
        Ok(Action::Remote(action)) => remote(action),
        Ok(Action::Init(shell)) => init(shell),
        Err(error) => return fail(&error),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // A report says all there is to say, with its own headline.
        Err(Error::Output(Failed::Report(lines))) => {
            eprintln!("{}", lines.join("\n"));
            ExitCode::FAILURE
        }
        // The command printed its result, which says what failed.
        Err(Error::Output(Failed::Shown)) => ExitCode::FAILURE,
        Err(error) => fail(&error),
    }
}

/// Prints an error as one line, `hotswap: <message>`, and exits 1.
fn fail(error: &dyn Display) -> ExitCode {
    eprintln!("hotswap: {error}");
    ExitCode::FAILURE
}

#[derive(Debug, Error)]
enum Error {
    #[error(transparent)]
    Output(#[from] Failed),
    #[error(transparent)]
    Env(#[from] hotswap_adapters::EnvError),
    #[error(transparent)]
    Client(#[from] client::ClientError),
    #[error(transparent)]
    Daemon(#[from] daemon::DaemonError),
    #[error(transparent)]
    SignIn(#[from] sign_in::SignInError),
    #[error(transparent)]
    Install(#[from] install::InstallError),
}

fn run_daemon() -> Result<(), Error> {
    Ok(daemon::run(&hotswap_adapters::Env::from_process()?)?)
}

fn send(request: &Request, view: &View) -> Result<(), Error> {
    let env = hotswap_adapters::Env::from_process()?;
    match client::Client::new(&env).call(request) {
        Ok(reply) => Ok(output::show(&reply, view, &env)?),
        Err(client::ClientError::Refused(error)) => Err(output::refused(error, view).into()),
        Err(error) => Err(error.into()),
    }
}

fn sign_in(app: hotswap_core::model::App, environment: Environment) -> Result<(), Error> {
    let env = hotswap_adapters::Env::from_process()?;
    let client = client::Client::new(&env);
    let reply = sign_in::run(&client, app.into(), environment)?;
    Ok(output::show(&reply, &View::Result, &env)?)
}

fn install(options: cli::InstallOptions) -> Result<(), Error> {
    let env = hotswap_adapters::Env::from_process()?;
    let service = SystemService::new(&env);
    output::print_lines(&install::install(&env, &client::Client::new(&env), &service, options)?);
    Ok(())
}

fn uninstall(purge: bool) -> Result<(), Error> {
    let env = hotswap_adapters::Env::from_process()?;
    let service = SystemService::new(&env);
    output::print_lines(&install::uninstall(&env, &client::Client::new(&env), &service, purge)?);
    Ok(())
}

fn remote(action: RemoteAction) -> Result<(), Error> {
    let env = hotswap_adapters::Env::from_process()?;
    Ok(remote::run(&client::Client::new(&env), action, &env)?)
}

fn init(shell: hotswap_core::remote::attach::Shell) -> Result<(), Error> {
    let env = hotswap_adapters::Env::from_process()?;
    output::print(&remote::init(shell, &env));
    Ok(())
}

/// Prints the report, and fails when a check failed.
fn doctor(environment: Environment) -> Result<(), Error> {
    let env = hotswap_adapters::Env::from_process()?;
    let client = client::Client::new(&env);
    Ok(output::finish(&doctor::run(
        &env,
        &client,
        &SystemService::new(&env),
        environment,
    ))?)
}

fn endpoint(start: bool) -> Result<(), Error> {
    let env = hotswap_adapters::Env::from_process()?;
    output::print(&api_endpoint::run(&client::Client::new(&env), start)?);
    Ok(())
}
