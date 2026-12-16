//! What the engine needs from the outside world. Adapters implement each port for real, and the
//! sandbox implements each one with a fake. A port reports facts; the engine decides.
//!
//! Ports that reach the outside world are `async`. Their real adapters run blocking work (files, the
//! password store, HTTPS, OS calls) on tokio's blocking pool, so the loop awaits them without stalling.
//! `Store` and `SignInHomes` are the exceptions: their files are small and local, so they work inline.

// The engine runs on a current-thread runtime and never moves these futures across threads, so the
// missing `Send` bound that this lint warns about is intended.
#![allow(async_fn_in_trait)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use hotswap_core::login::Identity;
use hotswap_core::model::{AccountKey, App, ThreadId};
use hotswap_core::secret::Secret;
use hotswap_core::service::CallError;
use hotswap_core::setup::Setup;
use hotswap_core::switching::Reopen;
use hotswap_core::usage::UsageReport;
use hotswap_core::usage::resets::SpendAnswer;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Map, Value};
use thiserror::Error;

use crate::engine::EventSender;

/// Every port the engine uses, as one bundle.
///
/// The engine is generic over this trait instead of holding trait objects: `async fn` in a trait isn't
/// object-safe, static dispatch costs nothing at run time, and one type parameter stands in for twelve.
/// Per-app ports are one type with one instance per app. The ports live as long as the engine.
pub trait Ports {
    type Clock: Clock;
    type Store: Store;
    type Vault: Vault;
    type LoginSlot: LoginSlot;
    type AppControl: AppControl;
    type Anthropic: Anthropic;
    type OpenAi: OpenAi;
    type Processes: Processes;
    type Transcripts: Transcripts;
    type Watcher: Watcher;
    type SignInHomes: SignInHomes;
    type ClaudeConfig: ClaudeConfig;

    fn clock(&self) -> &Self::Clock;
    fn store(&self) -> &Self::Store;
    fn vault(&self) -> &Self::Vault;
    fn login_slot(&self, app: App) -> &Self::LoginSlot;
    /// The app's process, or `None` when the app has nothing that holds its login in memory. Running
    /// Claude Code sessions re-read their login, so `claude-code` has none.
    fn app_control(&self, app: App) -> Option<&Self::AppControl>;
    fn anthropic(&self) -> &Self::Anthropic;
    fn openai(&self) -> &Self::OpenAi;
    fn processes(&self) -> &Self::Processes;
    fn transcripts(&self) -> &Self::Transcripts;
    fn watcher(&self) -> &Self::Watcher;
    fn sign_in_homes(&self) -> &Self::SignInHomes;
    fn claude_config(&self) -> &Self::ClaudeConfig;
}

/// A port that failed. Its message is for the log, so it never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct PortError(String);

impl PortError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// The current time, the local time zone, and waiting.
pub trait Clock {
    fn now(&self) -> Timestamp;
    /// For local times in the log and in messages.
    fn time_zone(&self) -> TimeZone;
    async fn sleep_until(&self, at: Timestamp);
}

/// hotswap's own files apart from the vault.
pub trait Store {
    /// The file's contents, or `None` when it doesn't exist yet.
    ///
    /// # Errors
    ///
    /// Returns an error when the file exists but can't be read.
    fn load(&self, file: StoreFile) -> Result<Option<Vec<u8>>, PortError>;

    /// Replaces the file atomically.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    fn save(&self, file: StoreFile, contents: &[u8]) -> Result<(), PortError>;

    /// Appends one line to `hotswap.log`. Past [`LOG_ROTATE_BYTES`], the log first moves to
    /// `hotswap.log.1`, replacing the one before.
    ///
    /// # Errors
    ///
    /// Returns an error when the log can't be written.
    fn append_log(&self, line: &str) -> Result<(), PortError>;
}

/// The size at which the log moves aside.
pub const LOG_ROTATE_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StoreFile {
    Settings,
    State,
}

/// A login as named parts, each a secret blob. The vault keeps one file per part, so a multi-megabyte
/// cookie database never passes through JSON. [`crate::login`] says which parts each app has.
#[derive(Debug, Clone, Default)]
pub struct LoginParts(BTreeMap<String, Secret<Vec<u8>>>);

impl LoginParts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, name: impl Into<String>, contents: Vec<u8>) {
        self.0.insert(name.into(), Secret::new(contents));
    }

    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.0.get(name).map(|part| part.expose().as_slice())
    }

    /// Each part's name and contents, in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.0
            .iter()
            .map(|(name, part)| (name.as_str(), part.expose().as_slice()))
    }

    /// Whether both hold the same parts with the same contents.
    pub fn same_as(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .iter()
                .all(|(name, part)| other.get(name) == Some(part.expose().as_slice()))
    }
}

/// Saved logins, one per app and account.
pub trait Vault {
    /// # Errors
    ///
    /// Returns an error when the saved login can't be read or decrypted.
    async fn get(&self, app: App, account: &AccountKey) -> Result<Option<LoginParts>, PortError>;

    /// Replaces the saved login, dropping any part the new one lacks.
    ///
    /// # Errors
    ///
    /// Returns an error when the login can't be written.
    async fn put(&self, app: App, account: &AccountKey, login: &LoginParts) -> Result<(), PortError>;

    /// # Errors
    ///
    /// Returns an error when the saved login exists but can't be removed.
    async fn delete(&self, app: App, account: &AccountKey) -> Result<(), PortError>;
}

/// One app's active login: where the app keeps it, as parts.
pub trait LoginSlot {
    /// The login the app uses now, or `None` when it has none.
    ///
    /// # Errors
    ///
    /// Returns an error when the app's files can't be read.
    async fn read_active(&self) -> Result<Option<LoginParts>, PortError>;

    /// Makes `login` the app's login, keeping whatever else the app stores beside it.
    ///
    /// # Errors
    ///
    /// Returns an error when the app's files can't be written.
    async fn write_active(&self, login: &LoginParts) -> Result<(), PortError>;

    /// Removes the login from this machine without signing out, so the app opens at its sign-in screen.
    ///
    /// # Errors
    ///
    /// Returns an error when the app's files can't be written.
    async fn clear(&self) -> Result<(), PortError>;

    /// What the app's files say beside the login.
    ///
    /// # Errors
    ///
    /// Returns an error when the app's files can't be read.
    async fn facts(&self) -> Result<SlotFacts, PortError>;

    /// What the app's files say about its setup: where the desktop app is meant to be and whether it is
    /// there, and where Codex's `config.toml` keeps logins.
    ///
    /// # Errors
    ///
    /// Returns an error when the app's setup can't be read.
    async fn setup(&self) -> Result<Setup, PortError>;

    /// The files whose changes mean the login may have changed.
    fn watched_files(&self) -> Vec<PathBuf>;
}

/// A change to a JSON config: the whole config it should become, from the config as it is.
pub type ConfigChange = Box<dyn Fn(&Map<String, Value>) -> Map<String, Value> + Send>;

/// What applying a [`ConfigChange`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigUpdate {
    /// The config already was what the change makes it.
    Unchanged,
    Updated,
    /// There is no config, and none was created.
    Missing,
}

/// Claude Code's own config, `~/.claude.json`, beside its login. Claude Code and its running sessions write
/// it too.
pub trait ClaudeConfig {
    /// Applies `change` to the config as it is just before the write, holding Claude Code's own lock on
    /// it, and writes only when that changes it. A missing config stays missing.
    ///
    /// # Errors
    ///
    /// Returns an error when the lock can't be taken, the config isn't a JSON object, or the change didn't
    /// hold because another program wrote the config meanwhile.
    async fn update(&self, change: ConfigChange) -> Result<ConfigUpdate, PortError>;
}

/// Facts an app's files hold beside its login, for the notes `list` and `doctor` show.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlotFacts {
    /// Whether the desktop app's cookies hold a claude.ai session; `None` for an app without cookies.
    pub chat_session: Option<bool>,
}

/// An app that holds its login in memory and must be quit for a switch.
pub trait AppControl {
    /// # Errors
    ///
    /// Returns an error when the processes can't be listed.
    async fn is_running(&self) -> Result<bool, PortError>;

    /// Asks the app to quit and waits up to `within` for it to exit. Returns whether it exited.
    ///
    /// # Errors
    ///
    /// Returns an error when the app can't be asked to quit.
    async fn quit(&self, within: SignedDuration) -> Result<bool, PortError>;

    /// Whether the running app shows a window on screen. A minimized window, one on another Space, and those
    /// of a hidden app don't count.
    ///
    /// # Errors
    ///
    /// Returns an error when the windows can't be counted.
    async fn shows_window(&self) -> Result<bool, PortError>;

    /// Opens the app, with its window or hidden in the background.
    ///
    /// # Errors
    ///
    /// Returns an error when the app can't be started.
    async fn open(&self, how: Reopen) -> Result<(), PortError>;

    /// Restarts Codex's background daemon if it runs.
    ///
    /// # Errors
    ///
    /// Returns an error when a running daemon couldn't be restarted.
    async fn restart_daemon(&self) -> Result<(), PortError>;

    /// Has Codex's daemon continue a thread with `message` as its next turn.
    ///
    /// # Errors
    ///
    /// Returns an error when the thread couldn't be continued.
    async fn continue_thread(&self, thread: &ThreadId, message: &str) -> Result<(), PortError>;

    /// The program a person runs to sign in to the app: the first of the app's commands that is there, or
    /// a bare name for the client to find on its own `PATH`.
    ///
    /// # Errors
    ///
    /// Returns an error when the app signs in some other way.
    async fn sign_in_command(&self) -> Result<PathBuf, PortError>;
}

/// Private folders for Codex sign-ins. Each is a `CODEX_HOME` of its own, set to keep the login in a file,
/// where `codex login` writes the new login without seeing the active one.
pub trait SignInHomes {
    /// Makes a new sign-in folder and returns its path.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder or its settings can't be written.
    fn create(&self) -> Result<PathBuf, PortError>;

    /// The login a sign-in left in its folder, or `None` when it left none.
    ///
    /// # Errors
    ///
    /// Returns an error when the login is there but can't be read.
    fn read_login(&self, home: &Path) -> Result<Option<LoginParts>, PortError>;

    /// Removes a sign-in folder and everything in it.
    ///
    /// # Errors
    ///
    /// Returns an error when `home` isn't a sign-in folder, or can't be removed.
    fn remove(&self, home: &Path) -> Result<(), PortError>;

    /// Removes every sign-in folder.
    ///
    /// # Errors
    ///
    /// Returns an error when a folder can't be removed.
    fn remove_all(&self) -> Result<(), PortError>;
}

/// What a token endpoint returns. The old refresh token stops working once this arrives.
#[derive(Debug, Clone)]
pub struct RenewedTokens {
    pub access_token: Secret<String>,
    pub refresh_token: Secret<String>,
    /// How long the new access token lasts, when the endpoint says.
    pub expires_in: Option<SignedDuration>,
    /// How long the new refresh token lasts, when the endpoint says.
    pub refresh_expires_in: Option<SignedDuration>,
    /// OpenAI also returns a new `id_token`.
    pub id_token: Option<Secret<String>>,
}

/// The Anthropic endpoints, for both Claude apps.
pub trait Anthropic {
    /// The account the token belongs to.
    ///
    /// # Errors
    ///
    /// Returns how the call failed.
    async fn profile(&self, access_token: &Secret<String>) -> Result<Identity, CallError>;

    /// The usage windows, and the banked resets when the inventory can be read.
    ///
    /// # Errors
    ///
    /// Returns how the call failed.
    async fn usage(&self, access_token: &Secret<String>) -> Result<UsageReport, CallError>;

    /// Spends the banked reset `grant` of the account in `organization`, as Claude Code does. It is sent
    /// once, never again.
    ///
    /// # Errors
    ///
    /// Returns how the call failed.
    async fn spend_reset(
        &self,
        access_token: &Secret<String>,
        organization: &str,
        grant: &str,
    ) -> Result<SpendAnswer, CallError>;

    /// Renews a login, asking for the `scopes` it was granted.
    ///
    /// # Errors
    ///
    /// Returns how the call failed.
    async fn renew(&self, refresh_token: &Secret<String>, scopes: &[String]) -> Result<RenewedTokens, CallError>;
}

/// The OpenAI endpoints, for Codex.
pub trait OpenAi {
    /// The usage windows, and the reset credits when the account's list of them can be read.
    ///
    /// # Errors
    ///
    /// Returns how the call failed.
    async fn usage(&self, access_token: &Secret<String>, workspace: &str) -> Result<UsageReport, CallError>;

    /// Spends the reset credit `credit`, as Codex does. It is sent once, never again.
    ///
    /// # Errors
    ///
    /// Returns how the call failed.
    async fn spend_reset(
        &self,
        access_token: &Secret<String>,
        workspace: &str,
        credit: &str,
    ) -> Result<SpendAnswer, CallError>;

    /// # Errors
    ///
    /// Returns how the call failed.
    async fn renew(&self, refresh_token: &Secret<String>) -> Result<RenewedTokens, CallError>;

    /// The claims a token carries, unverified, or `None` when it isn't a readable token.
    fn claims(&self, token: &Secret<String>) -> Option<serde_json::Value>;
}

/// Other processes.
pub trait Processes {
    /// One variable of the environment the process started with.
    ///
    /// # Errors
    ///
    /// Returns an error when the process's environment can't be read.
    async fn starting_env_var(&self, pid: u32, name: &str) -> Result<Option<String>, PortError>;

    /// Whether any process of the user hotswap runs as has a command line that `matches`.
    ///
    /// # Errors
    ///
    /// Returns an error when the processes can't be listed.
    async fn any_running(&self, matches: fn(&[String]) -> bool) -> Result<bool, PortError>;
}

/// The end of a transcript, and where the transcript ended when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tail {
    pub bytes: Vec<u8>,
    /// The transcript's length in bytes, where the entries written next start.
    pub end: u64,
}

/// The apps' session transcripts.
pub trait Transcripts {
    /// The last `bytes` bytes of the transcript, or `None` when it doesn't exist.
    ///
    /// # Errors
    ///
    /// Returns an error when the transcript exists but can't be read.
    async fn tail(&self, path: &Path, bytes: u64) -> Result<Option<Tail>, PortError>;

    /// The transcript from byte `from` to its end, or `None` when it doesn't exist. A `from` past the end
    /// reads nothing.
    ///
    /// # Errors
    ///
    /// Returns an error when the transcript exists but can't be read.
    async fn read_from(&self, path: &Path, from: u64) -> Result<Option<Vec<u8>>, PortError>;

    /// The transcript's first line, without its newline, and at most its first `bytes` bytes; `None` when
    /// it doesn't exist.
    ///
    /// # Errors
    ///
    /// Returns an error when the transcript exists but can't be read.
    async fn first_line(&self, path: &Path, bytes: u64) -> Result<Option<Vec<u8>>, PortError>;

    /// The folder Codex writes its rollouts in, one folder per day below it: `$CODEX_HOME/sessions`.
    fn codex_rollouts(&self) -> PathBuf;
}

/// File watching.
pub trait Watcher {
    /// Starts reporting changes to `files` as [`crate::Event::LoginChanged`] for `app` on `events`. A file
    /// whose folder doesn't exist yet is watched once the folder appears.
    ///
    /// # Errors
    ///
    /// Returns an error naming the places that can't be watched; the others are watched still.
    fn watch(&self, app: App, files: &[PathBuf], events: EventSender) -> Result<(), PortError>;

    /// Starts reporting the files written anywhere below `folder` as [`crate::Event::RolloutsWritten`] on
    /// `events`. Writes are gathered for about a second and reported together, so a burst costs one
    /// event. A folder that doesn't exist yet is watched once it appears.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder, or the nearest one above it that exists, can't be watched.
    fn watch_rollouts(&self, folder: &Path, events: EventSender) -> Result<(), PortError>;

    /// Reports writes to `files` as [`crate::Event::TranscriptsWritten`] on `events`, naming each file as
    /// `files` does, in place of the files an earlier call named; none stops the watch. Writes are gathered
    /// for about a second, as rollouts are.
    ///
    /// # Errors
    ///
    /// Returns an error naming the places that can't be watched; the others are watched still.
    fn watch_transcripts(&self, files: &[PathBuf], events: EventSender) -> Result<(), PortError>;
}
