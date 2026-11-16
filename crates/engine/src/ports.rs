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
use hotswap_core::model::{AccountKey, App, JobId, SessionId, ThreadId};
use hotswap_core::remote::attach::TerminalKey;
use hotswap_core::remote::command::{ClaudeCommand, Config};
use hotswap_core::remote::setup::LinkFacts;
use hotswap_core::secret::Secret;
use hotswap_core::service::CallError;
use hotswap_core::setup::Setup;
use hotswap_core::usage::UsageReport;
use hotswap_core::usage::resets::SpendAnswer;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use thiserror::Error;

use crate::engine::EventSender;

/// Every port the engine uses, as one bundle.
///
/// The engine is generic over this trait instead of holding trait objects: `async fn` in a trait isn't
/// object-safe, static dispatch costs nothing at run time, and one type parameter stands in for sixteen.
/// Per-app ports are one type with one instance per app. The ports live as long as the engine, and the
/// tasks that run beside its loop share them.
pub trait Ports: 'static {
    type Clock: Clock;
    type Store: Store;
    type Vault: Vault;
    type LoginSlot: LoginSlot;
    type AppControl: AppControl;
    type Anthropic: Anthropic;
    type OpenAi: OpenAi;
    type Processes: Processes;
    type ClaudeSessions: ClaudeSessions;
    type Transcripts: Transcripts;
    type Watcher: Watcher;
    type SignInHomes: SignInHomes;
    type RemoteConfig: RemoteConfig;
    type ClaudeCli: ClaudeCli;
    type AttachMarkers: AttachMarkers;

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
    fn claude_sessions(&self) -> &Self::ClaudeSessions;
    fn transcripts(&self) -> &Self::Transcripts;
    fn watcher(&self) -> &Self::Watcher;
    fn sign_in_homes(&self) -> &Self::SignInHomes;
    fn remote_config(&self) -> &Self::RemoteConfig;
    fn claude_cli(&self) -> &Self::ClaudeCli;
    fn attach_markers(&self) -> &Self::AttachMarkers;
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

    /// # Errors
    ///
    /// Returns an error when the app can't be started.
    async fn open(&self) -> Result<(), PortError>;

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

/// What the OS says about one process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    /// The command name, such as `claude`, without the `.exe` Windows adds.
    pub command: String,
    /// The terminal it runs in, if any: its tty device. Windows has none.
    pub tty: Option<String>,
    /// The process that started it, when it still runs.
    pub parent: Option<u32>,
}

/// How a process was started: what tells it from a later process that the OS gives the same pid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// Its command line, its program first.
    pub command_line: Vec<String>,
    /// When it started, to the second. A process that takes a pid after another ended starts later.
    pub started_at: Timestamp,
}

/// Other processes.
pub trait Processes {
    /// The process, or `None` when it no longer exists.
    ///
    /// # Errors
    ///
    /// Returns an error when the process can't be inspected.
    async fn info(&self, pid: u32) -> Result<Option<ProcessInfo>, PortError>;

    /// One variable of the environment the process started with.
    ///
    /// # Errors
    ///
    /// Returns an error when the process's environment can't be read.
    async fn starting_env_var(&self, pid: u32, name: &str) -> Result<Option<String>, PortError>;

    /// How the process on `pid` was started, or `None` when no process has that pid.
    ///
    /// # Errors
    ///
    /// Returns an error when the process can't be inspected.
    async fn launch(&self, pid: u32) -> Result<Option<Launch>, PortError>;

    /// The running processes whose command name is `program` and whose arguments, after the program,
    /// start with `args`.
    ///
    /// # Errors
    ///
    /// Returns an error when the processes can't be listed.
    async fn find(&self, program: &str, args: &[String]) -> Result<Vec<u32>, PortError>;

    /// Sends the process a signal. A process that is gone already is no error.
    ///
    /// # Errors
    ///
    /// Returns an error when the signal can't be sent.
    async fn signal(&self, pid: u32, signal: Signal) -> Result<(), PortError>;
}

/// A signal that ends a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Signal {
    /// Asks it to end, so it can save its state.
    Terminate,
    /// Ends it at once.
    Kill,
}

/// One of Claude Code's session status files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFile {
    pub pid: u32,
    pub session_id: SessionId,
    pub name: Option<String>,
    pub kind: String,
    pub status: String,
    /// The session's Remote Control connection, if it has one.
    pub bridge_session_id: Option<String>,
    /// The session's working folder, when its file says.
    pub cwd: Option<PathBuf>,
    /// A background session's job ID.
    pub job_id: Option<JobId>,
}

/// A background session's job record, `<config>/jobs/<job ID>/state.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRecord {
    pub session_id: SessionId,
    /// The flags Claude Code starts it with again.
    pub respawn_flags: Vec<String>,
}

/// Claude Code's own files about its sessions, in either config.
pub trait ClaudeSessions {
    /// The status files in the config's `sessions` folder.
    ///
    /// # Errors
    ///
    /// Returns an error when the status files can't be read.
    async fn list(&self, config: Config) -> Result<Vec<SessionFile>, PortError>;

    /// A background session's job record, or `None` when the config has none for that job.
    ///
    /// # Errors
    ///
    /// Returns an error when the record exists but can't be read.
    async fn job(&self, config: Config, job: &JobId) -> Result<Option<JobRecord>, PortError>;

    /// The pid of the config's background process, as its `daemon.status.json` names it, or `None` when
    /// the file names none.
    ///
    /// # Errors
    ///
    /// Returns an error when the file exists but can't be read.
    async fn background_process(&self, config: Config) -> Result<Option<u32>, PortError>;
}

/// Your Claude Code files, as setup reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct YourFiles {
    /// `~/.claude/settings.json`, or `null` when it is missing.
    pub settings: serde_json::Value,
    /// `~/.claude.json`, or `null` when it is missing. It holds no tokens.
    pub config: serde_json::Value,
}

/// The remote config folder, and your own Claude Code files where the remote config takes them from.
pub trait RemoteConfig {
    /// The remote config's folder.
    fn folder(&self) -> PathBuf;

    /// Your home folder.
    fn home(&self) -> PathBuf;

    /// Your Claude Code folder, `~/.claude`.
    fn yours(&self) -> PathBuf;

    /// Whether `path` is a folder, for a new remote session to start in.
    async fn is_folder(&self, path: &Path) -> bool;

    /// The path the hooks run hotswap by.
    fn program(&self) -> PathBuf;

    /// # Errors
    ///
    /// Returns an error when a file exists but can't be read or parsed.
    async fn your_files(&self) -> Result<YourFiles, PortError>;

    /// The remote config's `settings.json`, or `null` when it is missing.
    ///
    /// # Errors
    ///
    /// Returns an error when the file exists but can't be read or parsed.
    async fn settings(&self) -> Result<serde_json::Value, PortError>;

    /// The remote config's `.claude.json`, or `null` when it is missing.
    ///
    /// # Errors
    ///
    /// Returns an error when the file exists but can't be read or parsed.
    async fn config(&self) -> Result<serde_json::Value, PortError>;

    /// Replaces the remote config's `settings.json`, making the folder first.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    async fn write_settings(&self, settings: &serde_json::Value) -> Result<(), PortError>;

    /// Replaces the remote config's `.claude.json`, making the folder first.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    async fn write_config(&self, config: &serde_json::Value) -> Result<(), PortError>;

    /// What each entry of the mirror is: whether yours exists, and what the remote config has there.
    ///
    /// # Errors
    ///
    /// Returns an error when an entry can't be inspected.
    async fn links(&self) -> Result<Vec<LinkFacts>, PortError>;

    /// Points the remote config's entry at yours, replacing what is there; makes your folder first when
    /// `create_yours` says so.
    ///
    /// # Errors
    ///
    /// Returns an error when the link can't be made.
    async fn link(&self, name: &str, create_yours: bool) -> Result<(), PortError>;

    /// A conversation's transcript in your config, `projects/<folder>/<id>.jsonl`, or `None`.
    ///
    /// # Errors
    ///
    /// Returns an error when the projects folder can't be read.
    async fn transcript(&self, session_id: &SessionId) -> Result<Option<PathBuf>, PortError>;

    /// Appends one line to a transcript.
    ///
    /// # Errors
    ///
    /// Returns an error when the transcript can't be written.
    async fn append_to_transcript(&self, path: &Path, line: &str) -> Result<(), PortError>;

    /// Removes the login Claude Code keeps for the remote config in the password store, which `claude auth
    /// logout` may leave. A login that isn't there is no error.
    ///
    /// # Errors
    ///
    /// Returns an error when the login is there but can't be removed.
    async fn forget_login(&self) -> Result<(), PortError>;

    /// Deletes the remote config folder: its links, not what they point to.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder can't be deleted.
    async fn remove(&self) -> Result<(), PortError>;
}

/// The `claude` command line.
pub trait ClaudeCli {
    /// Runs `claude` with the command's arguments, folder, and environment, waits for it to exit, and
    /// returns what it printed.
    ///
    /// # Errors
    ///
    /// Returns an error when `claude` can't be started or exits with an error.
    async fn run(&self, command: &ClaudeCommand) -> Result<String, PortError>;
}

/// The files the shell hook looks for: one per terminal an attach is queued for.
pub trait AttachMarkers {
    /// Marks an attach as queued for the terminal.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    fn mark(&self, key: &TerminalKey) -> Result<(), PortError>;

    /// Removes the terminal's mark. A mark that isn't there is no error.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be removed.
    fn unmark(&self, key: &TerminalKey) -> Result<(), PortError>;

    /// Removes every mark.
    ///
    /// # Errors
    ///
    /// Returns an error when a file can't be removed.
    fn clear(&self) -> Result<(), PortError>;
}

/// The apps' session transcripts.
pub trait Transcripts {
    /// The last `bytes` bytes of the transcript, or `None` when it doesn't exist.
    ///
    /// # Errors
    ///
    /// Returns an error when the transcript exists but can't be read.
    async fn tail(&self, path: &Path, bytes: u64) -> Result<Option<Vec<u8>>, PortError>;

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
}
