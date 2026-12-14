//! `install` and `uninstall`. They run in the command's process, because they set up and take down the
//! daemon itself: the hooks that reach it, and the background service that runs it.

use std::path::{Path, PathBuf};

use hotswap_adapters::removal::{self, InstalledProgram};
use hotswap_adapters::service::{BackgroundService, ServiceSpec};
use hotswap_adapters::{Env, PasswordStore, read_app_json, write_app_json};
use hotswap_core::model::App;
use hotswap_core::output::install::{self as text, DaemonStop, Installed, PathRemoval, ProgramRemoval, Uninstalled};
use hotswap_core::output::{Printout, messages};
use hotswap_core::setup::account_moves::{self, EnvShapeError};
use hotswap_core::setup::hook_files::{self, Platform, Program, ShapeError};
use hotswap_core::setup::removal::Installation;
use hotswap_engine::ports::PortError;
use hotswap_engine::state::LoadError;
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_protocol::settings::AutoSwapSetting;
use thiserror::Error;

use crate::cli::InstallOptions;
use crate::client::{Client, ClientError};
use crate::local::{self, ProgramPathError, codex_hook_approved, commands_not_found, hook_files, on_path, program};

#[derive(Debug, Error)]
pub enum InstallError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("{file}: {source}")]
    HookFile {
        file: String,
        #[source]
        source: HookFileError,
    },
    #[error(transparent)]
    Program(#[from] ProgramPathError),
    #[error("couldn't set up the background service: {0}")]
    Service(#[source] PortError),
    #[error("couldn't remove the background service: {0}")]
    ServiceRemoval(#[source] PortError),
    #[error("couldn't delete hotswap's files: {0}")]
    Purge(#[source] PortError),
    #[error("couldn't read hotswap's settings ({file}), so nothing was deleted: {source}")]
    Settings {
        file: String,
        #[source]
        source: LoadError,
    },
    /// The daemon answered with a result of another kind, so it is another build.
    #[error("{}", messages::daemon_other_version())]
    Unexpected,
}

#[derive(Debug, Error)]
pub enum HookFileError {
    #[error(transparent)]
    Io(#[from] PortError),
    #[error(transparent)]
    Shape(#[from] ShapeError),
    #[error(transparent)]
    Env(#[from] EnvShapeError),
}

/// Writes the hooks, (re)starts the daemon through the service, applies `--no-auto`, saves each app's
/// active login, and returns what to print, ending with the one-time steps left. The hooks and the service
/// run this program, from where it was run, so a rerun from another place moves them there.
///
/// # Errors
///
/// Returns an error when a hook file can't be updated, the service can't be set up, or the daemon can't
/// be reached.
pub fn install(
    env: &Env,
    client: &Client,
    service: &impl BackgroundService,
    options: InstallOptions,
) -> Result<Vec<String>, InstallError> {
    let program = program(env)?;
    let files = hook_files(env);
    let mut hooks_changed = Vec::new();
    for file in &files {
        let changed = edit_hooks(&file.path, |root| {
            let hooks = hook_files::install(root, file.app, Program::new(&program, Platform::CURRENT))?;
            // Claude Code's settings also turn its session-account dialog off in every session.
            let dialog = file.app == App::ClaudeCode && account_moves::turn_dialog_off(root)?;
            Ok(hooks || dialog)
        })?;
        if changed {
            hooks_changed.push(file.app);
        }
    }

    // A running daemon may be an older build; the next request starts the new one. One of another
    // version can't be asked, but the service manager stops it below.
    match client.shut_down() {
        Ok(_) | Err(ClientError::OtherVersion) => {}
        Err(error) => return Err(error.into()),
    }
    if !options.no_service {
        service
            .install(&ServiceSpec::new(PathBuf::from(&program), env))
            .map_err(InstallError::Service)?;
    }

    if options.no_auto {
        client.call(&Request::SettingsSetAutoSwap {
            app: None,
            value: AutoSwapSetting::Off,
        })?;
    }
    // Listing saves each app's active login; no usage is read.
    let listed = client.call(&Request::AccountsList {
        apps: None,
        refresh: false,
        environment: Some(local::environment()),
    })?;
    let Outcome::Accounts { accounts } = listed.outcome else {
        return Err(InstallError::Unexpected);
    };

    let folder = Path::new(&program).parent().map(Path::to_path_buf).unwrap_or_default();
    // The daemon already read the settings, so one that doesn't load now leaves the default paths.
    let paths = local::settings(env).map(|settings| settings.paths).unwrap_or_default();
    // The hooks are written whether or not an app is installed, so they work once it is.
    let commands_not_found = commands_not_found(env, &paths);
    Ok(text::installed(&Installed {
        hook_files: files.iter().map(|file| env.tilde(&file.path)).collect(),
        hooks_changed,
        service: !options.no_service,
        auto_swap_off: options.no_auto,
        apps: &accounts.apps,
        commands_not_found,
        missing_from_path: (!on_path(&folder)).then(|| env.tilde(&folder)),
        codex_hook_approved: codex_hook_approved(env),
        stops_at_logout: service.stops_at_logout(),
    }))
}

/// Removes the hooks and the service and stops the daemon. With `purge`, also deletes the saved logins,
/// the vault key, and hotswap's folders; the apps keep the logins they use now. Then removes the program
/// itself the way it was installed, with the `PATH` line or entry the install script added, or says where
/// it is when hotswap didn't put it there. Fails once printed when the program is still there.
///
/// # Errors
///
/// Returns an error when the program can't find itself, a hook file can't be updated, the service can't
/// be removed, or the daemon can't be stopped before a purge.
pub fn uninstall(
    env: &Env,
    client: &Client,
    service: &impl BackgroundService,
    purge: bool,
) -> Result<Printout, InstallError> {
    // Found first, so nothing is taken down when the program can't be.
    let program = removal::installed_program(env).map_err(ProgramPathError::Unknown)?;
    let mut changed = Vec::new();
    for file in hook_files(env) {
        let removed = edit_hooks(&file.path, |root| {
            let hooks = hook_files::remove(root)?;
            // Only the value `install` writes goes; the approvals in `~/.claude.json` stay, as the person's own.
            let dialog = file.app == App::ClaudeCode && account_moves::remove_dialog_setting(root);
            Ok(hooks || dialog)
        })?;
        if removed {
            changed.push(env.tilde(&file.path));
        }
    }
    let service_removed = remove_service(service)?;
    let daemon = match client.shut_down() {
        Ok(true) => DaemonStop::Stopped,
        Ok(false) => DaemonStop::NotRunning,
        Err(ClientError::OtherVersion) if !purge => DaemonStop::OtherVersion,
        // The daemon owns the files a purge deletes, so it must be gone first.
        Err(error) => return Err(error.into()),
    };
    let mut left_alone = Vec::new();
    if purge {
        let settings = local::settings(env).map_err(|source| InstallError::Settings {
            file: env.tilde(&env.folders.settings()),
            source,
        })?;
        left_alone = env
            .folders
            .purge(&PasswordStore::new(&env.folders, settings.debug.file_stores))
            .map_err(InstallError::Purge)?
            .iter()
            .map(|target| env.tilde(target))
            .collect();
    }
    let (program, path) = remove_program(env, &program);
    Ok(text::uninstalled(&Uninstalled {
        hooks_removed_from: changed,
        service_removed,
        daemon,
        purged: purge,
        left_alone,
        os: std::env::consts::OS,
        path,
        program,
    }))
}

/// Removes the program the way it was installed, and once the install script's copy is gone, the `PATH`
/// line or entry the script added for it.
fn remove_program(env: &Env, program: &InstalledProgram) -> (ProgramRemoval, Vec<PathRemoval>) {
    match &program.installation {
        Installation::Script => {
            let removed = removal::remove_script_copy(env, program);
            let path = if matches!(removed, ProgramRemoval::Failed { .. }) {
                Vec::new()
            } else {
                removal::remove_path_line(env)
            };
            (removed, path)
        }
        Installation::Homebrew { prefix } => (removal::remove_with_homebrew(prefix), Vec::new()),
        Installation::Elsewhere => (
            ProgramRemoval::Elsewhere(removal::shown(env, &program.running)),
            Vec::new(),
        ),
    }
}

/// Removes the background service when it is installed for this home, and only then, so nothing asks the
/// service manager about a service that was never there or stops another home's daemon. Returns whether
/// there was one.
fn remove_service(service: &impl BackgroundService) -> Result<bool, InstallError> {
    if !service.is_installed() {
        return Ok(false);
    }
    service.uninstall().map_err(InstallError::ServiceRemoval)?;
    Ok(true)
}

/// Applies `edit` to the hook file's JSON, a missing file reading as empty, and writes it back when the
/// edit changed it. Returns whether it did.
fn edit_hooks(
    path: &Path,
    edit: impl FnOnce(&mut hotswap_adapters::Object) -> Result<bool, HookFileError>,
) -> Result<bool, InstallError> {
    let error = |source: HookFileError| InstallError::HookFile {
        file: path.display().to_string(),
        source,
    };
    let mut root = read_app_json(path).map_err(|e| error(e.into()))?.unwrap_or_default();
    let changed = edit(&mut root).map_err(error)?;
    if changed {
        write_app_json(path, &root).map_err(|e| error(e.into()))?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use hotswap_core::setup::ServiceState;

    use super::*;

    /// A service manager that only counts removals, and refuses them when `refuses` is set.
    struct Fake {
        installed: bool,
        refuses: bool,
        removed: Cell<u32>,
    }

    impl BackgroundService for Fake {
        fn is_installed(&self) -> bool {
            self.installed
        }

        fn status(&self) -> ServiceState {
            ServiceState::NotInstalled
        }

        fn install(&self, _spec: &ServiceSpec) -> Result<(), PortError> {
            Ok(())
        }

        fn uninstall(&self) -> Result<(), PortError> {
            self.removed.set(self.removed.get() + 1);
            if self.refuses {
                return Err(PortError::new("launchctl failed (exit status: 5): Input/output error"));
            }
            Ok(())
        }

        fn start(&self) -> Result<(), PortError> {
            Ok(())
        }
    }

    #[test]
    fn the_service_manager_is_asked_to_remove_only_an_installed_service() {
        let absent = Fake {
            installed: false,
            refuses: false,
            removed: Cell::new(0),
        };
        assert!(!remove_service(&absent).unwrap());
        assert_eq!(absent.removed.get(), 0);
        let present = Fake {
            installed: true,
            refuses: false,
            removed: Cell::new(0),
        };
        assert!(remove_service(&present).unwrap());
        assert_eq!(present.removed.get(), 1);
    }

    #[test]
    fn a_service_the_service_manager_wont_remove_fails_uninstall_saying_so() {
        let refusing = Fake {
            installed: true,
            refuses: true,
            removed: Cell::new(0),
        };
        let error = remove_service(&refusing).unwrap_err();
        assert_eq!(
            error.to_string(),
            "couldn't remove the background service: launchctl failed (exit status: 5): Input/output error"
        );
    }
}
