//! The apps: one port type for their active logins and one for controlling them, with each app's files
//! and commands behind them.

mod bundle;
pub(crate) mod claude_code;
pub(crate) mod claude_desktop;
pub(crate) mod codex;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hotswap_core::model::ThreadId;
use hotswap_core::setup::Setup;
use hotswap_core::switching::Reopen;
use hotswap_engine::ports::{AppControl, LoginParts, LoginSlot, PortError, SlotFacts};
use jiff::SignedDuration;

pub use self::claude_code::config::ClaudeConfigFile;

use self::bundle::Bundle;
use self::claude_code::ClaudeCodeFiles;
use self::claude_desktop::{DesktopApp, DesktopFiles};
use self::codex::CodexFiles;
use self::codex::commands::{Cli, CodexApp};
use crate::blocking;
use crate::env::Env;
use crate::storage::password_store::PasswordStore;

/// How often a quitting app is checked on.
const QUIT_POLL: Duration = Duration::from_millis(250);

/// Where one app keeps its login, translated to and from login parts. The calls block.
trait AppFiles: Send + Sync {
    fn read_active(&self) -> Result<Option<LoginParts>, PortError>;
    fn write_active(&self, login: &LoginParts) -> Result<(), PortError>;
    fn clear(&self) -> Result<(), PortError>;
    fn facts(&self) -> Result<SlotFacts, PortError> {
        Ok(SlotFacts::default())
    }
    fn setup(&self) -> Result<Setup, PortError>;
    fn watched_files(&self) -> Vec<PathBuf>;
}

pub struct AppLoginSlot(Arc<dyn AppFiles>);

impl AppLoginSlot {
    /// Claude Code's login in `env`'s home folder. Its tokens are an item in `store` on macOS, and in a
    /// file otherwise.
    pub(crate) fn claude_code(env: &Env, store: &PasswordStore) -> Self {
        Self(Arc::new(ClaudeCodeFiles::new(env, store)))
    }

    /// The Claude desktop app's login under `home`, with its safe-storage password in `store`, for the app
    /// at `app`.
    pub(crate) fn claude_desktop(home: &Path, store: &PasswordStore, app: Option<PathBuf>) -> Self {
        Self(Arc::new(DesktopFiles::new(home, store, app)))
    }

    /// Codex's login in `codex_home`.
    pub(crate) fn codex(codex_home: &Path) -> Self {
        Self(Arc::new(CodexFiles::new(codex_home)))
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn AppFiles) -> Result<T, PortError> + Send + 'static,
    ) -> Result<T, PortError> {
        let files = Arc::clone(&self.0);
        blocking(move || work(files.as_ref())).await
    }
}

impl LoginSlot for AppLoginSlot {
    async fn read_active(&self) -> Result<Option<LoginParts>, PortError> {
        self.run(|files| files.read_active()).await
    }

    async fn write_active(&self, login: &LoginParts) -> Result<(), PortError> {
        let login = login.clone();
        self.run(move |files| files.write_active(&login)).await
    }

    async fn clear(&self) -> Result<(), PortError> {
        self.run(|files| files.clear()).await
    }

    async fn facts(&self) -> Result<SlotFacts, PortError> {
        self.run(|files| files.facts()).await
    }

    async fn setup(&self) -> Result<Setup, PortError> {
        self.run(|files| files.setup()).await
    }

    fn watched_files(&self) -> Vec<PathBuf> {
        self.0.watched_files()
    }
}

/// What hotswap runs and stops for one app: its bundle, and the app's own background work. The calls
/// block.
trait AppProgram: Send + Sync {
    fn bundle(&self) -> &Bundle;
    fn restart_daemon(&self) -> Result<(), PortError>;
    fn continue_thread(&self, thread: &str, message: &str) -> Result<(), PortError>;
    fn sign_in_command(&self) -> Result<PathBuf, PortError>;
}

pub struct AppProcess(Arc<dyn AppProgram>);

impl AppProcess {
    pub(crate) fn claude_desktop(bundle: Option<PathBuf>) -> Self {
        Self(Arc::new(DesktopApp::new(bundle)))
    }

    pub(crate) fn codex(bundle: Option<PathBuf>, cli: Cli) -> Self {
        Self(Arc::new(CodexApp::new(bundle, cli)))
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn AppProgram) -> Result<T, PortError> + Send + 'static,
    ) -> Result<T, PortError> {
        let app = Arc::clone(&self.0);
        blocking(move || work(app.as_ref())).await
    }
}

impl AppControl for AppProcess {
    async fn is_running(&self) -> Result<bool, PortError> {
        self.run(|app| app.bundle().is_running()).await
    }

    async fn quit(&self, within: SignedDuration) -> Result<bool, PortError> {
        if !self.is_running().await? {
            return Ok(true);
        }
        self.run(|app| app.bundle().ask_to_quit()).await?;
        let deadline = Instant::now() + Duration::try_from(within).unwrap_or_default();
        loop {
            if !self.is_running().await? {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(QUIT_POLL).await;
        }
    }

    async fn shows_window(&self) -> Result<bool, PortError> {
        self.run(|app| app.bundle().shows_window()).await
    }

    async fn open(&self, how: Reopen) -> Result<(), PortError> {
        self.run(move |app| app.bundle().open(how)).await
    }

    async fn restart_daemon(&self) -> Result<(), PortError> {
        self.run(|app| app.restart_daemon()).await
    }

    async fn continue_thread(&self, thread: &ThreadId, message: &str) -> Result<(), PortError> {
        let (thread, message) = (thread.to_string(), message.to_owned());
        self.run(move |app| app.continue_thread(&thread, &message)).await
    }

    async fn sign_in_command(&self) -> Result<PathBuf, PortError> {
        self.run(|app| app.sign_in_command()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_codex_continues_threads() {
        let desktop = AppProcess::claude_desktop(Some(PathBuf::from("/nowhere/Claude.app")));
        assert!(desktop.continue_thread(&"t".into(), "m").await.is_err());
    }

    #[tokio::test]
    async fn an_app_missing_from_its_configured_path_never_runs_and_nothing_is_quit_or_opened() {
        let dir = tempfile::tempdir().unwrap();
        let codex_app = dir.path().join("ChatGPT.app");
        let cli = Cli::new(
            None,
            Some(&codex_app),
            dir.path(),
            crate::command::ProgramSearch::default(),
        );
        for app in [
            AppProcess::claude_desktop(Some(dir.path().join("Claude.app"))),
            AppProcess::codex(Some(codex_app), cli),
            AppProcess::claude_desktop(None),
        ] {
            assert!(!app.is_running().await.unwrap());
            assert!(app.quit(SignedDuration::ZERO).await.unwrap());
            assert!(!app.shows_window().await.unwrap());
            for how in [Reopen::Shown, Reopen::Hidden] {
                let error = app.open(how).await.unwrap_err().to_string();
                assert!(error.ends_with("isn't installed"), "{error}");
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn only_a_process_inside_the_configured_bundle_is_the_app_running() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Stand-in.app");
        let main = bundle.join("Contents/MacOS");
        std::fs::create_dir_all(&main).unwrap();
        let app = AppProcess::claude_desktop(Some(bundle.clone()));
        assert!(!app.is_running().await.unwrap());

        std::fs::copy("/bin/sleep", main.join("stand-in")).unwrap();
        // A whole, signed bundle: a copied program alone breaks its signature, and macOS then calls the
        // bundle damaged in a dialog on the desktop when the test asks about its windows.
        std::fs::write(
            bundle.join("Contents/Info.plist"),
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>"#,
                "<key>CFBundleExecutable</key><string>stand-in</string>",
                "<key>CFBundleIdentifier</key><string>dev.hotswap.test.stand-in</string>",
                "<key>CFBundlePackageType</key><string>APPL</string></dict></plist>",
            ),
        )
        .unwrap();
        let signed = std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&bundle)
            .output()
            .unwrap();
        assert!(signed.status.success(), "{}", String::from_utf8_lossy(&signed.stderr));
        let mut process = std::process::Command::new(main.join("stand-in"))
            .arg("30")
            .spawn()
            .unwrap();
        let running = app.is_running().await;
        // A process with no window, as an app running in the menu bar, counts none on screen.
        let shows_window = app.shows_window().await;
        process.kill().unwrap();
        process.wait().unwrap();
        assert!(running.unwrap());
        assert!(!shows_window.unwrap());
    }
}
