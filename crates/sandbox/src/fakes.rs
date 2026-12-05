//! Every engine port, implemented over the shared fake world.

// The ports are async because real adapters wait on the OS and the network; the fakes answer at once.
#![allow(clippy::unused_async_trait_impl)]

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::task::Poll;

use hotswap_core::login::Identity;
use hotswap_core::model::{AccountKey, App, JobId, Service, SessionId, ThreadId};
use hotswap_core::paths::CLAUDE_FOLDER;
use hotswap_core::remote::attach::TerminalKey;
use hotswap_core::remote::command::{ClaudeCommand, Config};
use hotswap_core::remote::setup::{LINKED, LinkFacts, LinkState};
use hotswap_core::secret::Secret;
use hotswap_core::service::{CallError, status};
use hotswap_core::setup::Setup;
use hotswap_core::usage::UsageReport;
use hotswap_core::usage::resets::SpendAnswer;
use hotswap_engine::EventSender;
use hotswap_engine::ports::{
    Anthropic, AppControl, AttachMarkers, ClaudeCli, ClaudeSessions, Clock, JobRecord, Launch, LoginParts, LoginSlot,
    OpenAi, PortError, Ports, ProcessInfo, Processes, RemoteConfig, RenewedTokens, SessionFile, SignInHomes, Signal,
    SlotFacts, Store, StoreFile, Transcripts, Vault, Watcher, YourFiles,
};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;

use crate::services::{FIVE_HOUR_NAME, SEVEN_DAY_NAME, UNAVAILABLE};
use crate::world::{Action, CODEX_PROGRAM, CODEX_ROLLOUTS, TOKEN_LIFETIME, World};

/// Every port, faked over one world.
pub struct FakePorts {
    clock: FakeClock,
    store: FakeStore,
    vault: FakeVault,
    slots: [FakeLoginSlot; 3],
    apps: [FakeAppControl; 2],
    anthropic: FakeAnthropic,
    openai: FakeOpenAi,
    processes: FakeProcesses,
    claude_sessions: FakeClaudeSessions,
    transcripts: FakeTranscripts,
    watcher: FakeWatcher,
    sign_in_homes: FakeSignInHomes,
    remote_config: FakeRemoteConfig,
    claude_cli: FakeClaudeCli,
    attach_markers: FakeAttachMarkers,
}

impl FakePorts {
    pub fn new(world: &Rc<World>) -> Self {
        let w = || Rc::clone(world);
        let slot = |app| FakeLoginSlot { world: w(), app };
        let control = |app| FakeAppControl { world: w(), app };
        Self {
            clock: FakeClock(w()),
            store: FakeStore(w()),
            vault: FakeVault(w()),
            slots: [slot(App::ClaudeCode), slot(App::ClaudeDesktop), slot(App::Codex)],
            apps: [control(App::ClaudeDesktop), control(App::Codex)],
            anthropic: FakeAnthropic(w()),
            openai: FakeOpenAi(w()),
            processes: FakeProcesses(w()),
            claude_sessions: FakeClaudeSessions(w()),
            transcripts: FakeTranscripts(w()),
            watcher: FakeWatcher(w()),
            sign_in_homes: FakeSignInHomes(w()),
            remote_config: FakeRemoteConfig(w()),
            claude_cli: FakeClaudeCli(w()),
            attach_markers: FakeAttachMarkers(w()),
        }
    }
}

impl Ports for FakePorts {
    type Clock = FakeClock;
    type Store = FakeStore;
    type Vault = FakeVault;
    type LoginSlot = FakeLoginSlot;
    type AppControl = FakeAppControl;
    type Anthropic = FakeAnthropic;
    type OpenAi = FakeOpenAi;
    type Processes = FakeProcesses;
    type ClaudeSessions = FakeClaudeSessions;
    type Transcripts = FakeTranscripts;
    type Watcher = FakeWatcher;
    type SignInHomes = FakeSignInHomes;
    type RemoteConfig = FakeRemoteConfig;
    type ClaudeCli = FakeClaudeCli;
    type AttachMarkers = FakeAttachMarkers;

    fn clock(&self) -> &FakeClock {
        &self.clock
    }

    fn store(&self) -> &FakeStore {
        &self.store
    }

    fn vault(&self) -> &FakeVault {
        &self.vault
    }

    fn login_slot(&self, app: App) -> &FakeLoginSlot {
        match app {
            App::ClaudeCode => &self.slots[0],
            App::ClaudeDesktop => &self.slots[1],
            App::Codex => &self.slots[2],
        }
    }

    fn app_control(&self, app: App) -> Option<&FakeAppControl> {
        match app {
            App::ClaudeCode => None,
            App::ClaudeDesktop => Some(&self.apps[0]),
            App::Codex => Some(&self.apps[1]),
        }
    }

    fn anthropic(&self) -> &FakeAnthropic {
        &self.anthropic
    }

    fn openai(&self) -> &FakeOpenAi {
        &self.openai
    }

    fn processes(&self) -> &FakeProcesses {
        &self.processes
    }

    fn claude_sessions(&self) -> &FakeClaudeSessions {
        &self.claude_sessions
    }

    fn transcripts(&self) -> &FakeTranscripts {
        &self.transcripts
    }

    fn watcher(&self) -> &FakeWatcher {
        &self.watcher
    }

    fn sign_in_homes(&self) -> &FakeSignInHomes {
        &self.sign_in_homes
    }

    fn remote_config(&self) -> &FakeRemoteConfig {
        &self.remote_config
    }

    fn claude_cli(&self) -> &FakeClaudeCli {
        &self.claude_cli
    }

    fn attach_markers(&self) -> &FakeAttachMarkers {
        &self.attach_markers
    }
}

/// The world's clock. Waiting moves the clock forward at once, so hours pass instantly.
pub struct FakeClock(Rc<World>);

/// Gives way once to other futures on the same task, as a real wait would, so work that waits side by
/// side, like Remote Control in several sessions, takes turns instead of running one after another.
async fn give_way() {
    let mut waited = false;
    std::future::poll_fn(|cx| {
        if waited {
            return Poll::Ready(());
        }
        waited = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        self.0.now()
    }

    fn time_zone(&self) -> TimeZone {
        TimeZone::UTC
    }

    async fn sleep_until(&self, at: Timestamp) {
        give_way().await;
        self.0.set_now(at);
    }
}

pub struct FakeStore(Rc<World>);

impl Store for FakeStore {
    fn load(&self, file: StoreFile) -> Result<Option<Vec<u8>>, PortError> {
        Ok(self.0.files.borrow().get(&file).cloned())
    }

    fn save(&self, file: StoreFile, contents: &[u8]) -> Result<(), PortError> {
        self.0.files.borrow_mut().insert(file, contents.to_vec());
        Ok(())
    }

    fn append_log(&self, line: &str) -> Result<(), PortError> {
        self.0.log.borrow_mut().push(line.to_owned());
        Ok(())
    }
}

pub struct FakeVault(Rc<World>);

impl Vault for FakeVault {
    async fn get(&self, app: App, account: &AccountKey) -> Result<Option<LoginParts>, PortError> {
        Ok(self.0.vault.borrow().get(&(app, account.clone())).cloned())
    }

    async fn put(&self, app: App, account: &AccountKey, login: &LoginParts) -> Result<(), PortError> {
        self.0.vault.borrow_mut().insert((app, account.clone()), login.clone());
        Ok(())
    }

    async fn delete(&self, app: App, account: &AccountKey) -> Result<(), PortError> {
        self.0.vault.borrow_mut().remove(&(app, account.clone()));
        Ok(())
    }
}

/// One app's active login in the world.
pub struct FakeLoginSlot {
    world: Rc<World>,
    app: App,
}

impl LoginSlot for FakeLoginSlot {
    async fn read_active(&self) -> Result<Option<LoginParts>, PortError> {
        if self.world.stalled_logins.borrow().contains(&self.app) {
            std::future::pending::<()>().await;
        }
        Ok(self.world.active.borrow().get(&self.app).cloned())
    }

    async fn write_active(&self, login: &LoginParts) -> Result<(), PortError> {
        if self.world.unwritable_logins.borrow().contains(&self.app) {
            return Err(PortError::new("the login file is read-only"));
        }
        self.world.active.borrow_mut().insert(self.app, login.clone());
        self.world.record(Action::WroteLogin(self.app));
        Ok(())
    }

    async fn clear(&self) -> Result<(), PortError> {
        self.world.active.borrow_mut().remove(&self.app);
        self.world.record(Action::ClearedLogin(self.app));
        Ok(())
    }

    async fn facts(&self) -> Result<SlotFacts, PortError> {
        Ok(SlotFacts {
            chat_session: self.world.chat_session.get().filter(|_| self.app == App::ClaudeDesktop),
        })
    }

    async fn setup(&self) -> Result<Setup, PortError> {
        self.world.setup(self.app).map_err(PortError::new)
    }

    fn watched_files(&self) -> Vec<PathBuf> {
        vec![PathBuf::from(format!("/fake/{}/login", self.app))]
    }
}

/// One app's process in the world.
pub struct FakeAppControl {
    world: Rc<World>,
    app: App,
}

impl FakeAppControl {
    fn restore_fails(&self) -> bool {
        self.world
            .apps
            .borrow()
            .get(&self.app)
            .is_some_and(|process| process.restore_fails)
    }
}

impl AppControl for FakeAppControl {
    async fn is_running(&self) -> Result<bool, PortError> {
        Ok(self.world.app_running(self.app))
    }

    async fn quit(&self, within: SignedDuration) -> Result<bool, PortError> {
        self.world.record(Action::Quit(self.app));
        let mut apps = self.world.apps.borrow_mut();
        let process = apps.entry(self.app).or_default();
        if process.refuses_to_quit {
            drop(apps);
            self.world.set_now(self.world.now() + within);
            return Ok(false);
        }
        process.running = false;
        Ok(true)
    }

    async fn open(&self) -> Result<(), PortError> {
        if self.restore_fails() {
            return Err(PortError::new("the app wouldn't open"));
        }
        self.world.record(Action::Open(self.app));
        self.world.open_app(self.app);
        Ok(())
    }

    async fn restart_daemon(&self) -> Result<(), PortError> {
        if self.restore_fails() {
            return Err(PortError::new("the daemon wouldn't restart"));
        }
        self.world.record(Action::RestartDaemon);
        Ok(())
    }

    async fn continue_thread(&self, thread: &ThreadId, message: &str) -> Result<(), PortError> {
        if self.world.continue_fails.get() {
            return Err(PortError::new("no such thread"));
        }
        self.world.record(Action::ContinuedThread {
            thread: thread.to_string(),
            message: message.to_owned(),
        });
        Ok(())
    }

    async fn sign_in_command(&self) -> Result<PathBuf, PortError> {
        match self.app {
            App::Codex => Ok(PathBuf::from(CODEX_PROGRAM)),
            App::ClaudeCode | App::ClaudeDesktop => Err(PortError::new("the app signs in some other way")),
        }
    }
}

/// Calls to a fake service, by its rules: an unknown or expired access token is rejected, and a refresh
/// token works once.
fn usage(world: &World, service: Service, token: &str) -> Result<UsageReport, CallError> {
    let now = world.now();
    let mut fake = world.service(service);
    if fake.unreachable {
        return Err(CallError::Network("unreachable".into()));
    }
    let Some(owner) = fake
        .access
        .get(token)
        .filter(|(_, expires_at)| *expires_at > now)
        .map(|(owner, _)| owner.clone())
    else {
        return Err(CallError::Status(status::UNAUTHORIZED));
    };
    let Some(person) = fake.people.get_mut(&owner) else {
        return Err(CallError::Status(status::UNAUTHORIZED));
    };
    person.usage_calls += 1;
    let usage = person.queued.pop_front().unwrap_or_else(|| person.usage.clone())?;
    Ok(UsageReport {
        usage,
        fable: person.fable,
        plan: person.plan.clone(),
        resets: person.resets.clone(),
    })
}

/// Spends the grant `id` of the account the token belongs to: the scripted answer when there is one, else a
/// reset of the grant while it holds one, which clears the account's windows as the service would. Every
/// request is recorded, so a test can count them.
fn spend(world: &World, service: Service, token: &str, id: &str) -> Result<SpendAnswer, CallError> {
    let now = world.now();
    let mut fake = world.service(service);
    if fake.unreachable {
        return Err(CallError::Network("unreachable".into()));
    }
    let Some(owner) = fake
        .access
        .get(token)
        .filter(|(_, expires_at)| *expires_at > now)
        .map(|(owner, _)| owner.clone())
    else {
        return Err(CallError::Status(status::UNAUTHORIZED));
    };
    let Some(person) = fake.people.get_mut(&owner) else {
        return Err(CallError::Status(status::UNAUTHORIZED));
    };
    person.spends.push(id.to_owned());
    if let Some(answer) = person.spend_answer.clone() {
        return answer;
    }
    let grant = person
        .resets
        .as_mut()
        .and_then(|resets| resets.grants.iter_mut().find(|grant| grant.id == id && grant.count > 0));
    Ok(match grant {
        Some(grant) => {
            grant.count -= 1;
            // A spend clears the windows the grant names; a Codex credit clears every window.
            let clears = |window: &str| service == Service::OpenAi || grant.clears.iter().any(|name| name == window);
            if let Ok(usage) = &mut person.usage {
                for (window, name) in [
                    (&mut usage.five_hour, FIVE_HOUR_NAME),
                    (&mut usage.weekly, SEVEN_DAY_NAME),
                ] {
                    if let Some(window) = window.as_mut().filter(|_| clears(name)) {
                        window.used_percent = 0.0;
                        window.resets_at = None;
                    }
                }
            }
            SpendAnswer::Spent {
                cleared: grant.clears.clone(),
                windows_reset: (service == Service::OpenAi).then_some(2),
            }
        }
        None => SpendAnswer::Refused {
            answer: String::from(UNAVAILABLE),
            reason: None,
        },
    })
}

fn renew(world: &World, service: Service, refresh: &str) -> Result<RenewedTokens, CallError> {
    let fake = world.service(service);
    if fake.unreachable {
        return Err(CallError::Network("unreachable".into()));
    }
    let Some(owner) = fake.refresh.get(refresh).cloned() else {
        return Err(CallError::Status(status::BAD_REQUEST));
    };
    if let Some(failure) = fake.people.get(&owner).and_then(|person| person.renewal.clone()) {
        return Err(failure);
    }
    drop(fake);
    // Issuing a whole login mints the tokens the same way a sign-in does.
    let app = match service {
        Service::Anthropic => App::ClaudeCode,
        Service::OpenAi => App::Codex,
    };
    let issued = world.issue(app, &owner);
    world.service(service).refresh.remove(refresh);
    let tokens = crate::world::tokens_of(app, &issued);
    Ok(RenewedTokens {
        access_token: Secret::new(tokens.access),
        refresh_token: Secret::new(tokens.refresh),
        expires_in: Some(TOKEN_LIFETIME),
        id_token: tokens.id.map(Secret::new),
    })
}

pub struct FakeAnthropic(Rc<World>);

impl Anthropic for FakeAnthropic {
    async fn profile(&self, access_token: &Secret<String>) -> Result<Identity, CallError> {
        let now = self.0.now();
        let fake = self.0.service(Service::Anthropic);
        if fake.unreachable {
            return Err(CallError::Network("unreachable".into()));
        }
        fake.access
            .get(access_token.expose())
            .filter(|(_, expires_at)| *expires_at > now)
            .and_then(|(owner, _)| fake.people.get(owner))
            .map(|person| person.identity.clone())
            .ok_or(CallError::Status(status::UNAUTHORIZED))
    }

    async fn usage(&self, access_token: &Secret<String>) -> Result<UsageReport, CallError> {
        usage(&self.0, Service::Anthropic, access_token.expose())
    }

    async fn spend_reset(
        &self,
        access_token: &Secret<String>,
        _organization: &str,
        grant: &str,
    ) -> Result<SpendAnswer, CallError> {
        spend(&self.0, Service::Anthropic, access_token.expose(), grant)
    }

    async fn renew(&self, refresh_token: &Secret<String>, _scopes: &[String]) -> Result<RenewedTokens, CallError> {
        renew(&self.0, Service::Anthropic, refresh_token.expose())
    }
}

pub struct FakeOpenAi(Rc<World>);

impl OpenAi for FakeOpenAi {
    async fn usage(&self, access_token: &Secret<String>, _workspace: &str) -> Result<UsageReport, CallError> {
        usage(&self.0, Service::OpenAi, access_token.expose())
    }

    async fn spend_reset(
        &self,
        access_token: &Secret<String>,
        _workspace: &str,
        credit: &str,
    ) -> Result<SpendAnswer, CallError> {
        spend(&self.0, Service::OpenAi, access_token.expose(), credit)
    }

    async fn renew(&self, refresh_token: &Secret<String>) -> Result<RenewedTokens, CallError> {
        renew(&self.0, Service::OpenAi, refresh_token.expose())
    }

    fn claims(&self, token: &Secret<String>) -> Option<serde_json::Value> {
        self.0.service(Service::OpenAi).claims.get(token.expose()).cloned()
    }
}

pub struct FakeProcesses(Rc<World>);

impl Processes for FakeProcesses {
    async fn info(&self, pid: u32) -> Result<Option<ProcessInfo>, PortError> {
        Ok(self.0.processes.borrow().get(&pid).map(|process| process.info.clone()))
    }

    async fn starting_env_var(&self, pid: u32, name: &str) -> Result<Option<String>, PortError> {
        Ok(self
            .0
            .processes
            .borrow()
            .get(&pid)
            .and_then(|process| process.env.get(name).cloned()))
    }

    async fn launch(&self, pid: u32) -> Result<Option<Launch>, PortError> {
        Ok(self
            .0
            .processes
            .borrow()
            .get(&pid)
            .map(|process| process.launch.clone()))
    }

    async fn find(&self, program: &str, args: &[String]) -> Result<Vec<u32>, PortError> {
        Ok(self
            .0
            .processes
            .borrow()
            .iter()
            .filter(|(_, process)| {
                process.info.command == program
                    && process
                        .launch
                        .command_line
                        .get(1..)
                        .is_some_and(|given| given.starts_with(args))
            })
            .map(|(pid, _)| *pid)
            .collect())
    }

    async fn signal(&self, pid: u32, signal: Signal) -> Result<(), PortError> {
        self.0.signal(pid, signal);
        Ok(())
    }
}

pub struct FakeClaudeSessions(Rc<World>);

impl ClaudeSessions for FakeClaudeSessions {
    async fn list(&self, config: Config) -> Result<Vec<SessionFile>, PortError> {
        Ok(match config {
            Config::Yours => self.0.sessions.borrow().clone(),
            Config::Remote => self.0.read_remote(|remote| remote.sessions.clone()),
        })
    }

    async fn job(&self, config: Config, job: &JobId) -> Result<Option<JobRecord>, PortError> {
        Ok(self.0.read_remote(|remote| {
            remote.jobs.get(&(config, job.to_string())).map(|job| JobRecord {
                session_id: job.session_id.as_str().into(),
                respawn_flags: job.flags.clone(),
            })
        }))
    }

    async fn background_process(&self, config: Config) -> Result<Option<u32>, PortError> {
        Ok(self.0.read_remote(|remote| remote.background.get(&config).copied()))
    }
}

/// Where the fake remote config is, and the fake home and binary.
pub const REMOTE_CONFIG: &str = "/fake/state/claude-remote";
const HOME: &str = "/fake/home";
const PROGRAM: &str = "/fake/bin/hotswap";

/// The remote config and your Claude Code files in the world.
pub struct FakeRemoteConfig(Rc<World>);

impl FakeRemoteConfig {
    fn transcript_path(id: &str) -> PathBuf {
        PathBuf::from(format!("{HOME}/.claude/projects/-src-app/{id}.jsonl"))
    }
}

impl RemoteConfig for FakeRemoteConfig {
    fn folder(&self) -> PathBuf {
        PathBuf::from(REMOTE_CONFIG)
    }

    fn home(&self) -> PathBuf {
        PathBuf::from(HOME)
    }

    fn yours(&self) -> PathBuf {
        PathBuf::from(HOME).join(CLAUDE_FOLDER)
    }

    async fn is_folder(&self, path: &Path) -> bool {
        self.0.read_remote(|remote| remote.folders.contains(path))
    }

    fn program(&self) -> PathBuf {
        PathBuf::from(PROGRAM)
    }

    async fn your_files(&self) -> Result<YourFiles, PortError> {
        Ok(self.0.read_remote(|remote| YourFiles {
            settings: remote.your_settings.clone(),
            config: remote.your_config.clone(),
        }))
    }

    async fn settings(&self) -> Result<Value, PortError> {
        Ok(self.0.read_remote(|remote| remote.settings.clone()))
    }

    async fn config(&self) -> Result<Value, PortError> {
        Ok(self.0.read_remote(|remote| remote.config.clone()))
    }

    async fn write_settings(&self, settings: &Value) -> Result<(), PortError> {
        self.0.remote(|remote| remote.settings = settings.clone());
        self.0.record(Action::WroteRemoteSettings);
        Ok(())
    }

    async fn write_config(&self, config: &Value) -> Result<(), PortError> {
        self.0.remote(|remote| remote.config = config.clone());
        self.0.record(Action::WroteRemoteConfig);
        Ok(())
    }

    async fn links(&self) -> Result<Vec<LinkFacts>, PortError> {
        Ok(self.0.read_remote(|remote| {
            LINKED
                .into_iter()
                .map(|name| LinkFacts {
                    name,
                    yours_exists: remote.yours.contains(name),
                    remote: remote.links.get(name).copied().unwrap_or(LinkState::Missing),
                })
                .collect()
        }))
    }

    async fn link(&self, name: &str, create_yours: bool) -> Result<(), PortError> {
        self.0.remote(|remote| {
            if create_yours {
                remote.yours.insert(name.to_owned());
            }
            remote.links.insert(name.to_owned(), LinkState::Linked);
        });
        self.0.record(Action::Linked(name.to_owned()));
        Ok(())
    }

    async fn transcript(&self, session_id: &SessionId) -> Result<Option<PathBuf>, PortError> {
        Ok(self
            .0
            .read_remote(|remote| remote.transcripts.contains_key(session_id.as_str()))
            .then(|| Self::transcript_path(session_id.as_str())))
    }

    async fn append_to_transcript(&self, path: &Path, line: &str) -> Result<(), PortError> {
        let id = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| PortError::new("not a transcript"))?
            .to_owned();
        self.0.remote(|remote| {
            remote.transcripts.entry(id).or_default().push(line.to_owned());
        });
        Ok(())
    }

    async fn forget_login(&self) -> Result<(), PortError> {
        self.0.record(Action::ForgotRemoteLogin);
        Ok(())
    }

    async fn remove(&self) -> Result<(), PortError> {
        self.0.remote(|remote| {
            remote.settings = Value::Null;
            remote.config = Value::Null;
            remote.links.clear();
        });
        self.0.record(Action::RemovedRemoteConfig);
        Ok(())
    }
}

/// `claude` in the world.
pub struct FakeClaudeCli(Rc<World>);

impl ClaudeCli for FakeClaudeCli {
    async fn run(&self, command: &ClaudeCommand) -> Result<String, PortError> {
        self.0.run_claude(command).map_err(PortError::new)
    }
}

/// Session transcripts the test wrote.
pub struct FakeTranscripts(Rc<World>);

impl Transcripts for FakeTranscripts {
    async fn tail(&self, path: &Path, bytes: u64) -> Result<Option<Vec<u8>>, PortError> {
        Ok(self.0.transcripts.borrow().get(path).map(|transcript| {
            let start = transcript
                .len()
                .saturating_sub(usize::try_from(bytes).unwrap_or(usize::MAX));
            transcript[start..].to_vec()
        }))
    }

    fn codex_rollouts(&self) -> PathBuf {
        PathBuf::from(CODEX_ROLLOUTS)
    }
}

/// Sign-in folders in the world, which a test signs in to as `codex login` would.
pub struct FakeSignInHomes(Rc<World>);

impl SignInHomes for FakeSignInHomes {
    fn create(&self) -> Result<PathBuf, PortError> {
        Ok(self.0.create_sign_in_home())
    }

    fn read_login(&self, home: &Path) -> Result<Option<LoginParts>, PortError> {
        match self.0.sign_in_homes.borrow().get(home) {
            Some(login) => Ok(login.clone()),
            None => Err(PortError::new(format!("{} isn't a sign-in folder", home.display()))),
        }
    }

    fn remove(&self, home: &Path) -> Result<(), PortError> {
        self.0.sign_in_homes.borrow_mut().remove(home);
        Ok(())
    }

    fn remove_all(&self) -> Result<(), PortError> {
        self.0.sign_in_homes.borrow_mut().clear();
        Ok(())
    }
}

/// Keeps each watcher's sender, so a test can report a changed login file or a written rollout the way a
/// real watcher does.
pub struct FakeWatcher(Rc<World>);

impl Watcher for FakeWatcher {
    fn watch(&self, app: App, _files: &[PathBuf], events: EventSender) -> Result<(), PortError> {
        self.0.watchers.borrow_mut().push((app, events));
        Ok(())
    }

    fn watch_rollouts(&self, _folder: &Path, events: EventSender) -> Result<(), PortError> {
        self.0.rollout_watchers.borrow_mut().push(events);
        Ok(())
    }
}

/// The attach markers in the world, by terminal key.
pub struct FakeAttachMarkers(Rc<World>);

impl AttachMarkers for FakeAttachMarkers {
    fn mark(&self, key: &TerminalKey) -> Result<(), PortError> {
        self.0.remote(|remote| {
            remote.markers.insert(key.to_string());
        });
        Ok(())
    }

    fn unmark(&self, key: &TerminalKey) -> Result<(), PortError> {
        self.0.remote(|remote| {
            remote.markers.remove(key.as_str());
        });
        Ok(())
    }

    fn clear(&self) -> Result<(), PortError> {
        self.0.remote(|remote| remote.markers.clear());
        Ok(())
    }
}
