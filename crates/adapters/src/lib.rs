//! The real implementations of the engine's ports: the OS, the apps' login files, and the services.
//!
//! Blocking work (files, the password store, HTTPS, OS commands) runs on tokio's blocking pool, so the
//! engine's loop awaits it without stalling. Every path comes from [`Env`], so tests point the adapters
//! at temporary folders and never at the real home folder.

#![warn(unreachable_pub)]

mod apps;
mod command;
mod env;
mod files;
mod json;
mod services;
mod storage;
mod system;

use std::path::PathBuf;

use hotswap_core::model::App;
use hotswap_core::settings::{Paths, Settings};
use hotswap_core::setup::Setup;
use hotswap_engine::ports::{PortError, Ports};

pub use apps::claude_code::cli::ClaudeProgram;
pub use apps::claude_code::remote::RemoteFolders;
pub use apps::claude_code::sessions::SessionFiles;
pub use apps::codex::sign_in::CodexSignInHomes;
pub use apps::codex::{CodexConfig, codex_config};
pub use apps::{AppLoginSlot, AppProcess};
pub use command::{ProgramSearch, program_to_run};
pub use env::{Env, EnvError, Folders, LOCK_FILE, SOCKET_FILE};
pub use files::create_private_dir;
#[cfg(unix)]
pub use files::mode;
pub use json::{Object, read_app_json, write_app_json};
pub use services::anthropic::AnthropicApi;
pub use services::openai::OpenAiApi;
pub use storage::password_store::PasswordStore;
pub use storage::store::FileStore;
pub use storage::vault::FileVault;
pub use system::attach::AttachFiles;
pub use system::clock::SystemClock;
pub use system::interrupt;
pub use system::processes::OsProcesses;
// A module rather than its items: every OS's service is public, so each compiles and is checked on every OS.
pub use system::service;
pub use system::transcripts::TranscriptFiles;
pub use system::watch::FileWatcher;
#[cfg(windows)]
pub use system::{detach, pipe};

/// Every port, for real.
pub struct RealPorts {
    clock: SystemClock,
    store: FileStore,
    vault: FileVault,
    slots: [AppLoginSlot; 3],
    apps: [AppProcess; 2],
    anthropic: AnthropicApi,
    openai: OpenAiApi,
    processes: OsProcesses,
    claude_sessions: SessionFiles,
    transcripts: TranscriptFiles,
    watcher: FileWatcher,
    sign_in_homes: CodexSignInHomes,
    remote_config: RemoteFolders,
    claude_cli: ClaudeProgram,
    attach_markers: AttachFiles,
}

impl RealPorts {
    /// The ports for the files and folders `env` names. The app paths, endpoints, and debug overrides in
    /// `settings` are read here, so a change to them takes effect when the daemon next starts.
    pub fn new(env: &Env, settings: &Settings) -> Self {
        let debug = &settings.debug;
        let paths = &settings.paths;
        let endpoints = debug.endpoints.clone().unwrap_or_default();
        let desktop_app = desktop_app(paths);
        let codex_app = codex_app(paths);
        let codex_cli = apps::codex::commands::Cli::new(
            paths.codex.as_deref(),
            codex_app.as_deref(),
            &env.codex_home,
            env.program_search(),
        );
        let passwords = PasswordStore::new(&env.folders, debug.file_stores);
        let remote_config = RemoteFolders::new(env, &passwords);
        Self {
            clock: SystemClock,
            store: FileStore::new(&env.folders),
            vault: FileVault::new(&env.folders, &passwords),
            slots: [
                AppLoginSlot::claude_code(env, &passwords),
                AppLoginSlot::claude_desktop(&env.home, &passwords, desktop_app.clone()),
                AppLoginSlot::codex(&env.codex_home),
            ],
            apps: [
                AppProcess::claude_desktop(desktop_app),
                AppProcess::codex(codex_app, codex_cli),
            ],
            anthropic: AnthropicApi::new(&endpoints),
            openai: OpenAiApi::new(&endpoints),
            processes: OsProcesses,
            claude_sessions: SessionFiles::new(env.claude_dir(), env.folders.remote_config()),
            transcripts: TranscriptFiles::new(&env.codex_home),
            watcher: FileWatcher::default(),
            sign_in_homes: CodexSignInHomes::new(&env.folders),
            remote_config,
            claude_cli: ClaudeProgram::new(env.program_search()),
            attach_markers: AttachFiles::new(&env.folders),
        }
    }
}

impl Ports for RealPorts {
    type Clock = SystemClock;
    type Store = FileStore;
    type Vault = FileVault;
    type LoginSlot = AppLoginSlot;
    type AppControl = AppProcess;
    type Anthropic = AnthropicApi;
    type OpenAi = OpenAiApi;
    type Processes = OsProcesses;
    type ClaudeSessions = SessionFiles;
    type Transcripts = TranscriptFiles;
    type Watcher = FileWatcher;
    type SignInHomes = CodexSignInHomes;
    type RemoteConfig = RemoteFolders;
    type ClaudeCli = ClaudeProgram;
    type AttachMarkers = AttachFiles;

    fn clock(&self) -> &SystemClock {
        &self.clock
    }

    fn store(&self) -> &FileStore {
        &self.store
    }

    fn vault(&self) -> &FileVault {
        &self.vault
    }

    fn login_slot(&self, app: App) -> &AppLoginSlot {
        match app {
            App::ClaudeCode => &self.slots[0],
            App::ClaudeDesktop => &self.slots[1],
            App::Codex => &self.slots[2],
        }
    }

    fn app_control(&self, app: App) -> Option<&AppProcess> {
        match app {
            App::ClaudeCode => None,
            App::ClaudeDesktop => Some(&self.apps[0]),
            App::Codex => Some(&self.apps[1]),
        }
    }

    fn anthropic(&self) -> &AnthropicApi {
        &self.anthropic
    }

    fn openai(&self) -> &OpenAiApi {
        &self.openai
    }

    fn processes(&self) -> &OsProcesses {
        &self.processes
    }

    fn claude_sessions(&self) -> &SessionFiles {
        &self.claude_sessions
    }

    fn transcripts(&self) -> &TranscriptFiles {
        &self.transcripts
    }

    fn watcher(&self) -> &FileWatcher {
        &self.watcher
    }

    fn sign_in_homes(&self) -> &CodexSignInHomes {
        &self.sign_in_homes
    }

    fn remote_config(&self) -> &RemoteFolders {
        &self.remote_config
    }

    fn claude_cli(&self) -> &ClaudeProgram {
        &self.claude_cli
    }

    fn attach_markers(&self) -> &AttachFiles {
        &self.attach_markers
    }
}

/// The `codex` commands to try, in order, for the paths in the settings: the configured one, the one on
/// `PATH`, and the one inside the Codex app.
pub fn codex_commands(paths: &Paths) -> Vec<PathBuf> {
    apps::codex::commands::candidates(paths.codex.as_deref(), codex_app(paths).as_deref())
}

/// Where the app's command is, for the paths in the settings and this search: the first of its commands
/// that is there to run, found as the daemon finds the command it signs in with. `None` for an app with no
/// command, or when none is there.
pub fn find_command(app: App, paths: &Paths, search: &ProgramSearch) -> Option<PathBuf> {
    let candidates = match app {
        App::Codex => codex_commands(paths),
        App::ClaudeCode | App::ClaudeDesktop => app.command().map(PathBuf::from).into_iter().collect(),
    };
    command::find_program(&candidates, search)
}

/// Where the settings say the Claude desktop app is, or `None` on an OS the app isn't made for.
pub fn desktop_app(paths: &Paths) -> Option<PathBuf> {
    paths.claude_desktop.clone().or_else(apps::claude_desktop::default_app)
}

/// The desktop app's setup for the paths in the settings, as the daemon reads it: whether it is where they
/// say, or made for this OS at all.
pub fn desktop_setup(paths: &Paths) -> Setup {
    apps::claude_desktop::setup(desktop_app(paths).as_deref())
}

fn codex_app(paths: &Paths) -> Option<PathBuf> {
    paths.codex_app.clone().or_else(apps::codex::commands::default_app)
}

/// Runs blocking work on tokio's blocking pool.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, PortError> + Send + 'static,
) -> Result<T, PortError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(PortError::new(format!("a background task failed: {error}"))))
}

/// The bytes as lowercase hexadecimal.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut hex, byte| {
            // Writing to a `String` can't fail.
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// The error for work this OS can't do yet.
fn unsupported(what: &str) -> PortError {
    PortError::new(format!("{what} is not supported on this OS yet"))
}

/// Wraps an I/O error with what was being done.
fn io_error(what: &str) -> impl FnOnce(std::io::Error) -> PortError + '_ {
    move |error| PortError::new(format!("couldn't {what}: {error}"))
}

#[cfg(test)]
mod tests {
    use hotswap_core::model::AccountKey;
    use hotswap_engine::login::part;
    use hotswap_engine::ports::{LoginParts, LoginSlot, Vault};

    use super::*;

    /// A unit test that reaches the OS password store panics, so these calls passing proves `file_stores`
    /// keeps every item in files.
    #[tokio::test]
    async fn file_stores_never_reach_the_os_password_store() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let env = Env {
            user: Some("someone".into()),
            codex_home: home.join(".codex"),
            folders: Folders::moved_to(dir.path().join("hs")),
            path: None,
            pathext: None,
            home,
        };
        let mut settings = Settings::default();
        settings.debug.file_stores = true;
        let ports = RealPorts::new(&env, &settings);
        let mut login = LoginParts::new();
        login.insert(part::OAUTH, b"{\"accessToken\":\"a\"}".to_vec());

        ports
            .vault()
            .put(App::ClaudeCode, &AccountKey::new("u", "o"), &login)
            .await
            .unwrap();
        let code = ports.login_slot(App::ClaudeCode);
        code.write_active(&login).await.unwrap();
        assert!(code.read_active().await.unwrap().is_some());
        #[cfg(target_os = "macos")]
        {
            // The folder store has no safe-storage password; the OS store would have panicked instead.
            let data = env.home.join("Library/Application Support/Claude");
            std::fs::create_dir_all(&data).unwrap();
            std::fs::write(data.join("config.json"), b"{\"oauth:tokenCache\":\"djEw\"}").unwrap();
            let error = ports.login_slot(App::ClaudeDesktop).read_active().await.unwrap_err();
            assert_eq!(
                error.to_string(),
                "the password store has no Claude Safe Storage password"
            );
        }

        let items = env.folders.data.join("password-store");
        assert!(items.join("hotswap").is_dir());
        assert_eq!(
            items.join("Claude Code-credentials/someone").exists(),
            cfg!(target_os = "macos")
        );
    }

    #[test]
    fn only_macos_has_the_apps_where_the_settings_leave_them_out() {
        let paths = Paths::default();
        let bundled = codex_commands(&paths).len() == 2;
        assert_eq!(desktop_app(&paths).is_some(), cfg!(target_os = "macos"));
        assert_eq!(bundled, cfg!(target_os = "macos"));
    }

    #[test]
    fn the_bundled_codex_is_inside_the_configured_app() {
        let paths = Paths {
            codex_app: Some(PathBuf::from("/sandbox/apps/ChatGPT.app")),
            ..Default::default()
        };
        assert_eq!(
            codex_commands(&paths),
            [
                PathBuf::from("codex"),
                PathBuf::from(
                    "/sandbox/apps/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex"
                ),
            ]
        );
    }
}
