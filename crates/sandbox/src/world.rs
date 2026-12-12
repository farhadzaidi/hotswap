//! The fake outside world every fake port shares: the clock, files, saved logins, the apps' active
//! logins, the services and their accounts, and the apps' processes. Tests script it and read it back.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use hotswap_core::login::Identity;
use hotswap_core::model::{AccountKey, App, Service};
use hotswap_core::remote::command::{ClaudeCommand, Config};
use hotswap_core::remote::moves::short_id;
use hotswap_core::remote::setup::LinkState;
use hotswap_core::service::CallError;
use hotswap_core::setup::Setup;
use hotswap_core::usage::resets::{Resets, SpendAnswer};
use hotswap_core::usage::{FableAllowance, Usage, Window};
use hotswap_engine::login::part;
use hotswap_engine::ports::{Launch, LoginParts, ProcessInfo, SessionFile, Signal, StoreFile};
use hotswap_engine::{Event, EventSender};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};

use crate::logins::CLAUDE_ACCOUNT_KEY;

/// How long the fake services' access tokens last.
pub(crate) const TOKEN_LIFETIME: SignedDuration = SignedDuration::from_hours(8);

/// How long a fake Claude Code login lasts before it must be signed in to again.
pub const REFRESH_LIFETIME: SignedDuration = SignedDuration::from_hours(30 * 24);

/// The claim OpenAI tokens carry their ChatGPT IDs in.
pub(crate) const OPENAI_AUTH_CLAIM: &str = "https://api.openai.com/auth";

/// The `codex` a person runs to sign in, as the fake Codex app finds it.
pub const CODEX_PROGRAM: &str = "/fake/bin/codex";

/// Where fake Codex writes its rollouts.
pub(crate) const CODEX_ROLLOUTS: &str = "/fake/codex/sessions";

/// Where the fake desktop app is installed.
const DESKTOP_APP: &str = "/fake/Applications/Claude.app";

/// The variable that points Claude Code at a config folder.
pub(crate) const CLAUDE_CONFIG_DIR_VAR: &str = "CLAUDE_CONFIG_DIR";
/// Claude Code's process name, and the argument its background sessions' processes run with.
const CLAUDE_COMMAND: &str = "claude";
const BACKGROUND_SESSION_ARG: &str = "bg-spare";
/// The kind a background session's status file gives.
pub(crate) const BACKGROUND_KIND: &str = "bg";
/// The limit Codex names in a rollout when a turn reaches its usage limit.
pub(crate) const RATE_LIMIT_REACHED: &str = "rate_limit_reached";

/// The first pid the fake remote processes get, well away from the pids tests pick by hand.
const FIRST_REMOTE_PID: u32 = 9000;
/// How many fake terminals the fake remote sessions take turns in.
const FAKE_TERMINALS: u32 = 100;
/// The usage a new person starts with, and when its windows reset.
const NEW_PERSON_FIVE_HOUR_PERCENT: f64 = 10.0;
const NEW_PERSON_WEEKLY_PERCENT: f64 = 20.0;
const FIVE_HOUR_RESETS_IN: SignedDuration = SignedDuration::from_hours(1);
const WEEKLY_RESETS_IN: SignedDuration = SignedDuration::from_hours(72);

/// What a fake service answers a usage call with.
pub type UsageAnswer = Result<Usage, CallError>;

/// Something a fake port was asked to do to the outside world, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Quit(App),
    Open(App),
    RestartDaemon,
    /// Codex's daemon was asked to continue a thread with a message.
    ContinuedThread {
        thread: String,
        message: String,
    },
    WroteLogin(App),
    ClearedLogin(App),
    /// A process got a signal.
    Signaled {
        pid: u32,
        signal: Signal,
    },
    /// `claude` ran with these arguments, in this folder, setting and removing these variables.
    RanClaude(ClaudeCommand),
    /// The remote config's entry was linked to yours.
    Linked(String),
    WroteRemoteSettings,
    WroteRemoteConfig,
    /// The remote config's own login was removed from the password store.
    ForgotRemoteLogin,
    RemovedRemoteConfig,
}

/// The shared fake world.
pub struct World {
    now: Cell<Timestamp>,
    pub(crate) files: RefCell<BTreeMap<StoreFile, Vec<u8>>>,
    pub(crate) log: RefCell<Vec<String>>,
    pub(crate) vault: RefCell<BTreeMap<(App, AccountKey), LoginParts>>,
    pub(crate) active: RefCell<BTreeMap<App, LoginParts>>,
    pub(crate) services: RefCell<BTreeMap<Service, FakeService>>,
    pub(crate) apps: RefCell<BTreeMap<App, AppProcess>>,
    pub(crate) actions: RefCell<Vec<Action>>,
    pub(crate) watchers: RefCell<Vec<(App, EventSender)>>,
    pub(crate) rollout_watchers: RefCell<Vec<EventSender>>,
    pub(crate) processes: RefCell<BTreeMap<u32, FakeProcess>>,
    pub(crate) sessions: RefCell<Vec<SessionFile>>,
    pub(crate) transcripts: RefCell<BTreeMap<PathBuf, Vec<u8>>>,
    /// Whether the desktop app's cookies hold a claude.ai session; `None` until a test says.
    pub(crate) chat_session: Cell<Option<bool>>,
    /// Codex's daemon fails to continue threads.
    pub(crate) continue_fails: Cell<bool>,
    /// The apps whose login can't be written.
    pub(crate) unwritable_logins: RefCell<BTreeSet<App>>,
    /// The apps whose login reads never return.
    pub(crate) stalled_logins: RefCell<BTreeSet<App>>,
    /// Each app's setup as its files tell it, or why they can't be read, where a test changed it.
    setups: RefCell<BTreeMap<App, Result<Setup, String>>>,
    /// The sign-in folders, with the login a sign-in left in each.
    pub(crate) sign_in_homes: RefCell<BTreeMap<PathBuf, Option<LoginParts>>>,
    sign_in_homes_made: Cell<u32>,
    issued: Cell<u32>,
    /// Every token and cookie the world issued, so tests can check none leaks.
    secrets: RefCell<Vec<String>>,
    /// The remote config, your Claude Code files, Claude Code's background sessions, and `claude` itself.
    pub(crate) remote: RefCell<RemoteWorld>,
}

/// What remote reaches: the files of both configs, the remote config's sessions, Claude Code's job records
/// and background processes, the attach markers, and how the fake `claude` behaves.
#[derive(Debug, Default)]
pub struct RemoteWorld {
    /// `~/.claude/settings.json` and `~/.claude.json`.
    pub your_settings: Value,
    pub your_config: Value,
    /// The remote config's `settings.json` and `.claude.json`.
    pub settings: Value,
    pub config: Value,
    /// The entries of your Claude Code folder that exist.
    pub yours: BTreeSet<String>,
    /// What the remote config has at each entry the mirror links.
    pub links: BTreeMap<String, LinkState>,
    /// The conversations that have a transcript, by session ID, with the lines hotswap appended.
    pub transcripts: BTreeMap<String, Vec<String>>,
    /// The remote config's session status files.
    pub sessions: Vec<SessionFile>,
    /// Background sessions' job records, by config and job ID.
    pub jobs: BTreeMap<(Config, String), FakeJob>,
    /// Each config's background process, while it runs.
    pub background: BTreeMap<Config, u32>,
    /// The folders that exist, for `remote new`.
    pub folders: BTreeSet<PathBuf>,
    /// The attach markers, by terminal key.
    pub markers: BTreeSet<String>,
    /// Every `claude` run fails.
    pub claude_fails: bool,
    /// What a session started with `claude --bg` does.
    pub resumed: Resumed,
    /// The pid the next process the fake `claude` starts gets.
    pub next_pid: u32,
    /// Background sessions Claude Code started as copies, by the ID they copied.
    pub copies: Vec<String>,
}

/// A background session's job record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeJob {
    pub session_id: String,
    pub name: Option<String>,
    /// The flags it is started with again.
    pub flags: Vec<String>,
}

/// What a session resumed in the background does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Resumed {
    /// It starts and connects at once.
    #[default]
    Connects,
    /// It starts, and never connects.
    NeverConnects,
    /// It never starts.
    NeverStarts,
}

/// A fake Anthropic or OpenAI: its accounts and the tokens it issued.
#[derive(Default)]
pub(crate) struct FakeService {
    pub(crate) people: BTreeMap<String, Person>,
    /// Access tokens: whose, and when they expire.
    pub(crate) access: BTreeMap<String, (String, Timestamp)>,
    /// Refresh tokens that still work, and whose they are.
    pub(crate) refresh: BTreeMap<String, String>,
    /// What each issued token says about itself.
    pub(crate) claims: BTreeMap<String, Value>,
    /// Every call fails as if the network were down.
    pub(crate) unreachable: bool,
}

/// One account at a fake service.
pub(crate) struct Person {
    pub(crate) identity: Identity,
    pub(crate) usage: UsageAnswer,
    pub(crate) queued: VecDeque<UsageAnswer>,
    /// How renewal fails, when it does.
    pub(crate) renewal: Option<CallError>,
    pub(crate) usage_calls: usize,
    /// Fable's allowance each usage answer lists, when the account has one.
    pub(crate) fable: Option<FableAllowance>,
    /// The plan each usage answer names, as the service writes it.
    pub(crate) plan: Option<String>,
    /// The banked resets each usage answer lists; `None` for an inventory that can't be read.
    pub(crate) resets: Option<Resets>,
    /// What every spend is answered with, instead of spending the grant it names.
    pub(crate) spend_answer: Option<Result<SpendAnswer, CallError>>,
    /// The grant each spend request named, in order.
    pub(crate) spends: Vec<String>,
}

/// One app's process.
#[derive(Default)]
pub(crate) struct AppProcess {
    pub(crate) running: bool,
    pub(crate) refuses_to_quit: bool,
    pub(crate) restore_fails: bool,
}

pub(crate) struct FakeProcess {
    pub(crate) info: ProcessInfo,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) launch: Launch,
    /// The signals it outlives.
    pub(crate) outlives: BTreeSet<Signal>,
    /// When it exits, a process just like it, started later, takes its pid at once.
    pub(crate) pid_reused: bool,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    /// An empty world at 2026-11-07 12:00 UTC.
    pub fn new() -> Self {
        let start = "2026-11-07T12:00:00Z".parse().unwrap_or(Timestamp::UNIX_EPOCH);
        Self {
            now: Cell::new(start),
            files: RefCell::default(),
            log: RefCell::default(),
            vault: RefCell::default(),
            active: RefCell::default(),
            services: RefCell::default(),
            apps: RefCell::default(),
            actions: RefCell::default(),
            watchers: RefCell::default(),
            rollout_watchers: RefCell::default(),
            processes: RefCell::default(),
            sessions: RefCell::default(),
            transcripts: RefCell::default(),
            chat_session: Cell::new(None),
            continue_fails: Cell::new(false),
            unwritable_logins: RefCell::default(),
            stalled_logins: RefCell::default(),
            setups: RefCell::default(),
            sign_in_homes: RefCell::default(),
            sign_in_homes_made: Cell::new(0),
            issued: Cell::new(0),
            secrets: RefCell::default(),
            remote: RefCell::new(RemoteWorld {
                next_pid: FIRST_REMOTE_PID,
                ..RemoteWorld::default()
            }),
        }
    }

    pub fn now(&self) -> Timestamp {
        self.now.get()
    }

    /// Moves the clock to `at`; it never goes back.
    pub fn set_now(&self, at: Timestamp) {
        if at > self.now.get() {
            self.now.set(at);
        }
    }

    /// Adds an account at the service. `handle` is how the test refers to it: its display name is the
    /// handle capitalized, its email `<handle>@example.com`, and its usage 10% and 20%.
    pub fn add_account(&self, service: Service, handle: &str) {
        let mut display = handle.to_owned();
        if let Some(first) = display.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        let person = Person {
            identity: Identity {
                key: key(service, handle),
                email: Some(format!("{handle}@example.com")),
                display_name: Some(display),
            },
            usage: Ok(self.usage(NEW_PERSON_FIVE_HOUR_PERCENT, NEW_PERSON_WEEKLY_PERCENT)),
            queued: VecDeque::new(),
            renewal: None,
            usage_calls: 0,
            fable: None,
            plan: None,
            resets: None,
            spend_answer: None,
            spends: Vec::new(),
        };
        self.service(service).people.insert(handle.to_owned(), person);
    }

    /// Usage whose windows reset in an hour and in three days.
    pub fn usage(&self, five_hour: f64, weekly: f64) -> Usage {
        Usage {
            five_hour: Some(Window {
                used_percent: five_hour,
                resets_at: Some(self.now() + FIVE_HOUR_RESETS_IN),
            }),
            weekly: Some(Window {
                used_percent: weekly,
                resets_at: Some(self.now() + WEEKLY_RESETS_IN),
            }),
        }
    }

    /// What the service answers every usage call for the account with from now on.
    pub fn set_usage(&self, service: Service, handle: &str, answer: UsageAnswer) {
        self.person(service, handle, |person| person.usage = answer);
    }

    /// The account's usage from now on: the percentages used of its 5-hour and weekly windows.
    pub fn set_used(&self, service: Service, handle: &str, five_hour: f64, weekly: f64) {
        let usage = self.usage(five_hour, weekly);
        self.set_usage(service, handle, Ok(usage));
    }

    /// Forgets the usage calls made so far for every account of the service.
    pub fn forget_usage_calls(&self, service: Service) {
        for person in self.service(service).people.values_mut() {
            person.usage_calls = 0;
        }
    }

    /// Answers for the account's next usage calls, before the standing answer.
    pub fn queue_usage(&self, service: Service, handle: &str, answers: impl IntoIterator<Item = UsageAnswer>) {
        self.person(service, handle, |person| person.queued.extend(answers));
    }

    pub fn usage_calls(&self, service: Service, handle: &str) -> usize {
        self.person(service, handle, |person| person.usage_calls)
    }

    /// Fable's allowance the service lists for the account from now on, or none.
    pub fn set_fable(&self, service: Service, handle: &str, fable: Option<FableAllowance>) {
        self.person(service, handle, |person| person.fable = fable);
    }

    /// The plan the service names for the account from now on, as the service writes it, or none.
    pub fn set_plan(&self, service: Service, handle: &str, plan: Option<&str>) {
        self.person(service, handle, |person| person.plan = plan.map(str::to_owned));
    }

    /// The banked resets the service lists for the account from now on; `None` for an inventory it can't
    /// give. A spend takes one from the grant it names.
    pub fn set_resets(&self, service: Service, handle: &str, resets: Option<Resets>) {
        self.person(service, handle, |person| person.resets = resets);
    }

    /// The account's banked resets as the service holds them now.
    pub fn resets(&self, service: Service, handle: &str) -> Option<Resets> {
        self.person(service, handle, |person| person.resets.clone())
    }

    /// What the service answers every spend for the account with from now on, spending nothing.
    pub fn answer_spends(&self, service: Service, handle: &str, answer: Result<SpendAnswer, CallError>) {
        self.person(service, handle, |person| person.spend_answer = Some(answer));
    }

    /// The grant each request to spend one of the account's resets named, in order.
    pub fn spends(&self, service: Service, handle: &str) -> Vec<String> {
        self.person(service, handle, |person| person.spends.clone())
    }

    /// How the account's renewals fail from now on, or `None` for working.
    pub fn set_renewal(&self, service: Service, handle: &str, failure: Option<CallError>) {
        self.person(service, handle, |person| person.renewal = failure);
    }

    /// The service stops accepting every token it issued for the account, as when a session is revoked.
    pub fn revoke(&self, service: Service, handle: &str) {
        let mut services = self.services.borrow_mut();
        let fake = services.entry(service).or_default();
        fake.access.retain(|_, (owner, _)| owner != handle);
        fake.refresh.retain(|_, owner| owner != handle);
    }

    /// Every call to the service fails as if the network were down.
    pub fn set_unreachable(&self, service: Service, unreachable: bool) {
        self.service(service).unreachable = unreachable;
    }

    /// A fresh login for the account, as the app would store it after signing in.
    pub fn issue(&self, app: App, handle: &str) -> LoginParts {
        let service = app.service();
        let n = self.issued.get() + 1;
        self.issued.set(n);
        let identity = self.person(service, handle, |person| person.identity.clone());
        let expires_at = self.now() + TOKEN_LIFETIME;
        let access = format!("access-{handle}-{n}");
        let refresh = format!("refresh-{handle}-{n}");
        let id_token = format!("id-{handle}-{n}");
        let cookies = format!("cookies-{handle}-{n}");
        self.secrets
            .borrow_mut()
            .extend([&access, &refresh, &id_token, &cookies].map(String::clone));
        {
            let mut fake = self.service(service);
            fake.access.insert(access.clone(), (handle.to_owned(), expires_at));
            fake.refresh.insert(refresh.clone(), handle.to_owned());
        }
        let mut parts = LoginParts::new();
        match app {
            App::ClaudeCode => {
                parts.insert(
                    part::OAUTH,
                    to_bytes(&json!({
                        "accessToken": access,
                        "refreshToken": refresh,
                        "expiresAt": expires_at.as_millisecond(),
                        "refreshTokenExpiresAt": (self.now() + REFRESH_LIFETIME).as_millisecond(),
                        "scopes": ["user:inference", "user:profile"],
                    })),
                );
                parts.insert(part::ACCOUNT, to_bytes(&account_json(&identity, handle)));
            }
            App::ClaudeDesktop => {
                let cache_key = format!("acct:uuid-{handle}|desktop:org-{handle}:user:profile");
                parts.insert(
                    part::OAUTH,
                    to_bytes(&json!({
                        cache_key: {"token": access, "expiresAt": expires_at.as_millisecond(), "scopes": ["user:profile"]},
                    })),
                );
                parts.insert(part::COOKIES, cookies.into_bytes());
            }
            App::Codex => {
                let mut fake = self.service(service);
                fake.claims.insert(
                    id_token.clone(),
                    json!({
                        "sub": format!("user-{handle}"),
                        "email": identity.email,
                        "name": identity.display_name,
                        OPENAI_AUTH_CLAIM: {"chatgpt_user_id": format!("user-{handle}"), "chatgpt_account_id": format!("ws-{handle}")},
                    }),
                );
                fake.claims
                    .insert(access.clone(), json!({"exp": expires_at.as_second()}));
                parts.insert(
                    part::AUTH,
                    to_bytes(&json!({
                        "auth_mode": "chatgpt",
                        "OPENAI_API_KEY": null,
                        "tokens": {"id_token": id_token, "access_token": access, "refresh_token": refresh, "account_id": format!("ws-{handle}")},
                        "last_refresh": self.now().to_string(),
                    })),
                );
            }
        }
        parts
    }

    /// Every token and cookie issued so far, whether or not it still works.
    pub fn issued_secrets(&self) -> Vec<String> {
        self.secrets.borrow().clone()
    }

    /// The app signs in to the account by itself. Nothing is notified; see `Scenario::sign_in`.
    pub fn sign_in(&self, app: App, handle: &str) {
        let login = self.issue(app, handle);
        self.active.borrow_mut().insert(app, login);
    }

    /// The app renews its active login's tokens, as Claude Code and Codex do while an account is in use.
    /// The old refresh token stops working.
    pub fn renew_active(&self, app: App) {
        let Some(handle) = self.active_handle(app) else {
            return;
        };
        let old = self.active.borrow().get(&app).cloned();
        let mut login = self.issue(app, &handle);
        if let Some(account) = old.as_ref().and_then(|old| old.get(part::ACCOUNT)) {
            login.insert(part::ACCOUNT, account.to_vec());
        }
        if let Some(old) = &old {
            self.service(app.service()).refresh.remove(&tokens_of(app, old).refresh);
        }
        self.active.borrow_mut().insert(app, login);
    }

    /// The account's saved login for the app is replaced by a fresh login of another account, as when a
    /// login was once saved under the wrong account.
    pub fn misfile_saved_login(&self, app: App, handle: &str, under: &str) {
        let login = self.issue(app, handle);
        self.vault.borrow_mut().insert((app, key(app.service(), under)), login);
    }

    /// The app's login is gone, as after logging out.
    pub fn log_out(&self, app: App) {
        self.active.borrow_mut().remove(&app);
    }

    /// A running Claude Code session writes back a `~/.claude.json` that names another account.
    pub fn write_stale_claude_json(&self, handle: &str) {
        let identity = self.person(Service::Anthropic, handle, |person| person.identity.clone());
        if let Some(login) = self.active.borrow_mut().get_mut(&App::ClaudeCode) {
            login.insert(part::ACCOUNT, to_bytes(&account_json(&identity, handle)));
        }
    }

    /// The app's active login.
    pub fn active_login(&self, app: App) -> Option<LoginParts> {
        self.active.borrow().get(&app).cloned()
    }

    /// Whose tokens the app's active login holds.
    pub fn active_handle(&self, app: App) -> Option<String> {
        let login = self.active.borrow().get(&app).cloned()?;
        self.token_owner(app, &login)
    }

    /// The account's saved login for the app, if hotswap saved one.
    pub fn saved_login(&self, app: App, handle: &str) -> Option<LoginParts> {
        self.vault.borrow().get(&(app, key(app.service(), handle))).cloned()
    }

    /// Whose tokens a login holds.
    pub fn token_owner(&self, app: App, login: &LoginParts) -> Option<String> {
        self.service(app.service())
            .access
            .get(&tokens_of(app, login).access)
            .map(|(owner, _)| owner.clone())
    }

    /// Whom a Claude Code login's account part names.
    pub fn named_account(login: &LoginParts) -> Option<String> {
        let account: Value = serde_json::from_slice(login.get(part::ACCOUNT)?).ok()?;
        account["accountUuid"]
            .as_str()?
            .strip_prefix("uuid-")
            .map(str::to_owned)
    }

    /// Whether two logins hold the same tokens.
    pub fn same_tokens(app: App, a: &LoginParts, b: &LoginParts) -> bool {
        let (a, b) = (tokens_of(app, a), tokens_of(app, b));
        a.access == b.access && a.refresh == b.refresh
    }

    /// A watched login file changed; watchers report it.
    pub fn touch_login_file(&self, app: App) {
        for (watched, events) in self.watchers.borrow().iter() {
            if *watched == app {
                // The scenario holds the receiver for as long as the world exists.
                let _ = events.send(Event::LoginChanged(app));
            }
        }
    }

    /// The app is running.
    pub fn open_app(&self, app: App) {
        self.apps.borrow_mut().entry(app).or_default().running = true;
    }

    pub fn app_running(&self, app: App) -> bool {
        self.apps.borrow().get(&app).is_some_and(|process| process.running)
    }

    /// The app ignores requests to quit.
    pub fn refuse_quit(&self, app: App) {
        self.apps.borrow_mut().entry(app).or_default().refuses_to_quit = true;
    }

    /// Reopening the app and restarting Codex's daemon fail.
    pub fn fail_restore(&self, app: App) {
        self.apps.borrow_mut().entry(app).or_default().restore_fails = true;
    }

    /// Codex's daemon fails to continue threads.
    pub fn fail_continue(&self) {
        self.continue_fails.set(true);
    }

    /// Writing the app's login fails from now on, so every switch of the app fails.
    pub fn fail_login_writes(&self, app: App) {
        self.unwritable_logins.borrow_mut().insert(app);
    }

    /// Reading the app's login never returns from now on, as a password-store read does while a prompt
    /// nobody sees waits for an answer.
    pub fn stall_login_reads(&self, app: App) {
        self.stalled_logins.borrow_mut().insert(app);
    }

    /// Whether the desktop app's cookies hold a claude.ai session.
    pub fn set_chat_session(&self, signed_in: bool) {
        self.chat_session.set(Some(signed_in));
    }

    /// What the app's files say about its setup from now on, or why they can't be read. Unless a test
    /// says otherwise, the desktop app is installed and Codex keeps its login in a file.
    pub fn set_setup(&self, app: App, setup: Result<Setup, String>) {
        self.setups.borrow_mut().insert(app, setup);
    }

    pub(crate) fn setup(&self, app: App) -> Result<Setup, String> {
        self.setups.borrow().get(&app).cloned().unwrap_or_else(|| {
            Ok(match app {
                App::ClaudeCode => Setup::ClaudeCode,
                App::ClaudeDesktop => Setup::ClaudeDesktop {
                    path: Some(DESKTOP_APP.to_owned()),
                    installed: true,
                },
                App::Codex => Setup::Codex {
                    credentials_store: None,
                },
            })
        })
    }

    pub(crate) fn create_sign_in_home(&self) -> PathBuf {
        let n = self.sign_in_homes_made.get() + 1;
        self.sign_in_homes_made.set(n);
        let home = PathBuf::from(format!("/fake/sign-in/{n}"));
        self.sign_in_homes.borrow_mut().insert(home.clone(), None);
        home
    }

    /// The sign-in folders that exist.
    pub fn sign_in_homes(&self) -> Vec<PathBuf> {
        self.sign_in_homes.borrow().keys().cloned().collect()
    }

    /// `codex login`, run with `CODEX_HOME` set to the sign-in folder, signs in to the account there. The
    /// active login stays as it is.
    ///
    /// # Panics
    ///
    /// Panics when the folder doesn't exist, which is a mistake in the test.
    pub fn codex_signs_in_at(&self, home: &Path, handle: &str) {
        let login = self.issue(App::Codex, handle);
        self.leave_in_sign_in_home(home, login);
    }

    /// Leaves `login` in the sign-in folder, as a sign-in that wrote it would.
    ///
    /// # Panics
    ///
    /// Panics when the folder doesn't exist, which is a mistake in the test.
    pub fn leave_in_sign_in_home(&self, home: &Path, login: LoginParts) {
        match self.sign_in_homes.borrow_mut().get_mut(home) {
            Some(left) => *left = Some(login),
            None => panic!("{} isn't a sign-in folder", home.display()),
        }
    }

    pub fn actions(&self) -> Vec<Action> {
        self.actions.borrow().clone()
    }

    pub fn log_lines(&self) -> Vec<String> {
        self.log.borrow().clone()
    }

    /// What the engine saved in one of its files.
    pub fn file(&self, file: StoreFile) -> Option<Vec<u8>> {
        self.files.borrow().get(&file).cloned()
    }

    /// Replaces one of the engine's files, as a person editing it would. An engine reads it when it starts.
    pub fn write_file(&self, file: StoreFile, contents: &[u8]) {
        self.files.borrow_mut().insert(file, contents.to_vec());
    }

    /// Adds a process the fake OS reports, started now.
    pub fn add_process(&self, pid: u32, info: ProcessInfo, env: impl IntoIterator<Item = (String, String)>) {
        self.processes.borrow_mut().insert(
            pid,
            FakeProcess {
                info,
                env: env.into_iter().collect(),
                launch: Launch {
                    command_line: Vec::new(),
                    started_at: self.now(),
                },
                outlives: BTreeSet::new(),
                pid_reused: false,
            },
        );
    }

    /// The process exits. When its pid is to be reused, a process just like it starts on it now.
    pub fn end_process(&self, pid: u32) {
        let mut processes = self.processes.borrow_mut();
        let Some(ended) = processes.remove(&pid) else {
            return;
        };
        if ended.pid_reused {
            let mut successor = ended;
            successor.launch.started_at = self.now();
            successor.pid_reused = false;
            processes.insert(pid, successor);
        }
    }

    /// Gives a process its command line.
    pub fn set_command_line(&self, pid: u32, command_line: &[&str]) {
        if let Some(process) = self.processes.borrow_mut().get_mut(&pid) {
            process.launch.command_line = command_line.iter().map(|arg| (*arg).to_owned()).collect();
        }
    }

    /// When the process exits, the OS gives its pid to a new process with the same command line and
    /// environment, as a busy machine can.
    pub fn reuse_pid(&self, pid: u32) {
        if let Some(process) = self.processes.borrow_mut().get_mut(&pid) {
            process.pid_reused = true;
        }
    }

    /// When the process on `pid` started, or `None` when there is none.
    pub fn process_started_at(&self, pid: u32) -> Option<Timestamp> {
        self.processes
            .borrow()
            .get(&pid)
            .map(|process| process.launch.started_at)
    }

    /// Makes a process outlive a signal.
    pub fn outlives(&self, pid: u32, signal: Signal) {
        if let Some(process) = self.processes.borrow_mut().get_mut(&pid) {
            process.outlives.insert(signal);
        }
    }

    /// A signal reaches a process: unless it outlives that signal, it exits, and its status file goes, in
    /// either config.
    pub(crate) fn signal(&self, pid: u32, signal: Signal) {
        self.record(Action::Signaled { pid, signal });
        let ends = self
            .processes
            .borrow()
            .get(&pid)
            .is_some_and(|process| !process.outlives.contains(&signal));
        if ends {
            self.end_session_process(pid);
        }
    }

    /// The session process exits, and Claude Code removes its status file.
    fn end_session_process(&self, pid: u32) {
        self.end_process(pid);
        self.sessions.borrow_mut().retain(|session| session.pid != pid);
        self.remote.borrow_mut().sessions.retain(|session| session.pid != pid);
    }

    /// Changes what remote reaches.
    pub fn remote(&self, change: impl FnOnce(&mut RemoteWorld)) {
        change(&mut self.remote.borrow_mut());
    }

    /// Reads what remote reaches.
    pub fn read_remote<T>(&self, read: impl FnOnce(&RemoteWorld) -> T) -> T {
        read(&self.remote.borrow())
    }

    /// A session running on the remote config, with its `claude` process.
    pub fn add_remote_session(&self, session: SessionFile) {
        self.add_process(
            session.pid,
            ProcessInfo {
                command: String::from(CLAUDE_COMMAND),
                tty: None,
                parent: None,
            },
            [],
        );
        self.set_command_line(session.pid, &[CLAUDE_COMMAND, BACKGROUND_SESSION_ARG]);
        self.remote.borrow_mut().sessions.push(session);
    }

    /// A `claude attach` process in a terminal on `tty`, showing the background session `job`.
    pub fn attach_client(&self, pid: u32, job: &str, tty: &str) {
        self.add_process(
            pid,
            ProcessInfo {
                command: String::from(CLAUDE_COMMAND),
                tty: Some(tty.to_owned()),
                parent: Some(1),
            },
            [],
        );
        self.set_command_line(pid, &[CLAUDE_COMMAND, "attach", job]);
    }

    /// Claude Code's background process for a config dies, as a crash would. Its sessions keep running.
    pub fn kill_background_process(&self, config: Config) {
        let pid = self.remote.borrow_mut().background.remove(&config);
        if let Some(pid) = pid {
            self.end_process(pid);
        }
    }

    /// The config's status files.
    fn sessions_of(&self, config: Config) -> Vec<SessionFile> {
        match config {
            Config::Yours => self.sessions.borrow().clone(),
            Config::Remote => self.remote.borrow().sessions.clone(),
        }
    }

    /// Starts the config's background process when it doesn't run, as any `claude` command does.
    fn background_process(&self, config: Config) -> u32 {
        if let Some(pid) = self.remote.borrow().background.get(&config) {
            return *pid;
        }
        let pid = self.next_pid();
        self.add_process(
            pid,
            ProcessInfo {
                command: String::from(CLAUDE_COMMAND),
                tty: None,
                parent: Some(1),
            },
            [],
        );
        self.set_command_line(pid, &[CLAUDE_COMMAND, "daemon", "run"]);
        self.remote.borrow_mut().background.insert(config, pid);
        pid
    }

    fn next_pid(&self) -> u32 {
        let mut remote = self.remote.borrow_mut();
        remote.next_pid += 1;
        remote.next_pid
    }

    /// What the fake `claude` does with a command, as Claude Code does on the config `CLAUDE_CONFIG_DIR`
    /// names: starts, wakes, stops, and removes background sessions, lists them, and signs out. Returns what
    /// it printed.
    pub(crate) fn run_claude(&self, command: &ClaudeCommand) -> Result<String, String> {
        self.record(Action::RanClaude(command.clone()));
        if self.read_remote(|remote| remote.claude_fails) {
            return Err(String::from("claude: command not found"));
        }
        let config = if command.set.iter().any(|(name, _)| name == CLAUDE_CONFIG_DIR_VAR) {
            Config::Remote
        } else {
            Config::Yours
        };
        let args: Vec<&str> = command.args.iter().map(String::as_str).collect();
        match args[..] {
            ["--bg", ref rest @ ..] => {
                self.background_process(config);
                Ok(self.start_background(config, rest, command.folder.clone()))
            }
            ["stop", job] => {
                self.background_process(config);
                let pid = self
                    .sessions_of(config)
                    .iter()
                    .find(|session| session.job_id.as_ref().is_some_and(|id| id == job))
                    .map(|session| session.pid);
                match pid {
                    Some(pid) => {
                        self.end_session_process(pid);
                        // Claude Code's background process exits once its last session is gone.
                        if self
                            .sessions_of(config)
                            .iter()
                            .all(|session| session.kind != BACKGROUND_KIND)
                        {
                            self.kill_background_process(config);
                        }
                        Ok(format!("stopped {job}\n"))
                    }
                    None => Err(format!("No job matching '{job}'")),
                }
            }
            ["rm", job] => match self.remote.borrow_mut().jobs.remove(&(config, job.to_owned())) {
                Some(_) => Ok(format!("removed {job}\n")),
                None => Err(format!("No job matching '{job}'")),
            },
            ["agents", "--json"] => {
                self.background_process(config);
                Ok(String::from("[]\n"))
            }
            ["auth", "logout"] => {
                self.remote(|remote| {
                    if let Some(config) = remote.config.as_object_mut() {
                        config.remove(CLAUDE_ACCOUNT_KEY);
                    }
                });
                Ok(String::new())
            }
            _ => Ok(String::new()),
        }
    }

    /// `claude --bg [--resume <id>] <flags> <message>`: a new background session, the same one woken with
    /// its saved flags, or, as Claude Code does, a copy under a new ID when flags meet a job record or a
    /// process that still has the conversation open.
    fn start_background(&self, config: Config, rest: &[&str], folder: Option<PathBuf>) -> String {
        let (resume, flags) = match rest {
            ["--resume", id, flags @ .., _message] => (Some(*id), flags),
            [flags @ .., _message] => (None, flags),
            [] => (None, &[][..]),
        };
        let resumed = self.read_remote(|remote| remote.resumed);
        let open_elsewhere = |id: &str| {
            [Config::Yours, Config::Remote]
                .into_iter()
                .flat_map(|config| self.sessions_of(config))
                .any(|session| session.session_id == id)
        };
        let mut id = resume.map_or_else(
            || format!("{:08x}-0000-4000-8000-000000000000", self.next_pid()),
            str::to_owned,
        );
        let saved = self.read_remote(|remote| remote.jobs.get(&(config, short_id(&id).to_owned())).cloned());
        if resume.is_some() && ((!flags.is_empty() && saved.is_some()) || open_elsewhere(&id)) {
            self.remote(|remote| remote.copies.push(id.clone()));
            id = format!("c0{:06x}-0000-4000-8000-000000000000", self.next_pid());
        }
        let flags: Vec<String> = if flags.is_empty() {
            saved.as_ref().map(|job| job.flags.clone()).unwrap_or_default()
        } else {
            flags.iter().map(|flag| (*flag).to_owned()).collect()
        };
        let name = flags
            .windows(2)
            .find(|pair| pair[0] == "--name")
            .map(|pair| pair[1].clone())
            .or_else(|| saved.as_ref().and_then(|job| job.name.clone()));
        let job = short_id(&id).to_owned();
        self.remote(|remote| {
            remote.jobs.insert(
                (config, job.clone()),
                FakeJob {
                    session_id: id.clone(),
                    name: name.clone(),
                    flags: flags.clone(),
                },
            );
        });
        if resumed != Resumed::NeverStarts {
            let pid = self.next_pid();
            let parent = self.background_process(config);
            self.add_process(
                pid,
                ProcessInfo {
                    command: String::from(CLAUDE_COMMAND),
                    tty: Some(format!("/dev/ttys9{:02}", pid % FAKE_TERMINALS)),
                    parent: Some(parent),
                },
                [],
            );
            self.set_command_line(pid, &[CLAUDE_COMMAND, BACKGROUND_SESSION_ARG]);
            let connects = flags.iter().any(|flag| flag == "--remote-control") && resumed == Resumed::Connects;
            let file = SessionFile {
                pid,
                session_id: id.as_str().into(),
                name: name.clone(),
                kind: String::from(BACKGROUND_KIND),
                status: String::from("idle"),
                bridge_session_id: connects.then(|| format!("session_{job}")),
                cwd: folder,
                job_id: Some(job.as_str().into()),
            };
            match config {
                Config::Yours => self.sessions.borrow_mut().push(file),
                Config::Remote => self.remote.borrow_mut().sessions.push(file),
            }
        }
        match name {
            Some(name) => format!("backgrounded · {job} · {name}\n"),
            None => format!("backgrounded · {job}\n"),
        }
    }

    /// Where a session's transcript is.
    pub fn transcript_path(session: &str) -> PathBuf {
        PathBuf::from(format!("/fake/transcripts/{session}.jsonl"))
    }

    /// The session adds one entry, a line of JSON, to its transcript.
    pub fn append_transcript(&self, session: &str, line: &str) {
        let mut transcripts = self.transcripts.borrow_mut();
        let transcript = transcripts.entry(Self::transcript_path(session)).or_default();
        transcript.extend_from_slice(line.as_bytes());
        transcript.push(b'\n');
    }

    /// Where a Codex thread's rollout is: in the folder of the day the thread started.
    pub fn rollout_path(thread: &str) -> PathBuf {
        PathBuf::from(format!(
            "{CODEX_ROLLOUTS}/2026/11/07/rollout-2026-11-07T12-00-00-{thread}.jsonl"
        ))
    }

    /// Codex adds one entry, a line of JSON, to the thread's rollout, and the rollout watch reports it.
    pub fn append_rollout(&self, thread: &str, line: &str) {
        let path = Self::rollout_path(thread);
        let mut transcripts = self.transcripts.borrow_mut();
        let rollout = transcripts.entry(path.clone()).or_default();
        rollout.extend_from_slice(line.as_bytes());
        rollout.push(b'\n');
        for events in self.rollout_watchers.borrow().iter() {
            // The scenario holds the receiver for as long as the world exists.
            let _ = events.send(Event::RolloutsWritten(vec![path.clone()]));
        }
    }

    /// A turn of the Codex thread reaches a usage limit, which Codex records in the thread's rollout.
    pub fn hit_codex_limit(&self, thread: &str) {
        self.append_rollout(thread, &codex_limit_line(self.now(), RATE_LIMIT_REACHED));
    }

    /// Adds a Claude Code session status file.
    pub fn add_session(&self, session: SessionFile) {
        self.sessions.borrow_mut().push(session);
    }

    /// Changes the session status file of the process `pid`.
    pub fn update_session(&self, pid: u32, change: impl FnOnce(&mut SessionFile)) {
        if let Some(session) = self.sessions.borrow_mut().iter_mut().find(|session| session.pid == pid) {
            change(session);
        }
    }

    pub(crate) fn record(&self, action: Action) {
        self.actions.borrow_mut().push(action);
    }

    pub(crate) fn service(&self, service: Service) -> std::cell::RefMut<'_, FakeService> {
        std::cell::RefMut::map(self.services.borrow_mut(), |services| {
            services.entry(service).or_default()
        })
    }

    /// Runs `f` on the account at the service.
    ///
    /// # Panics
    ///
    /// Panics when the test never added the account, which is a mistake in the test.
    fn person<T>(&self, service: Service, handle: &str, f: impl FnOnce(&mut Person) -> T) -> T {
        let mut fake = self.service(service);
        match fake.people.get_mut(handle) {
            Some(person) => f(person),
            None => panic!("the test never added {service} account {handle}"),
        }
    }
}

/// What Codex records in a rollout when a turn reaches a usage limit: a token count, written at `at`, that
/// names the limit.
pub fn codex_limit_line(at: Timestamp, limit: &str) -> String {
    json!({
        "timestamp": at.to_string(),
        "type": "event_msg",
        "payload": {
            "type": "token_count",
            "info": null,
            "rate_limits": {"primary": {"used_percent": 100.0}, "rate_limit_reached_type": limit},
        },
    })
    .to_string()
}

/// The account key the fake services give an account.
pub fn key(service: Service, handle: &str) -> AccountKey {
    match service {
        Service::Anthropic => AccountKey::new(&format!("uuid-{handle}"), &format!("org-{handle}")),
        Service::OpenAi => AccountKey::new(&format!("user-{handle}"), &format!("ws-{handle}")),
    }
}

fn account_json(identity: &Identity, handle: &str) -> Value {
    json!({
        "accountUuid": format!("uuid-{handle}"),
        "organizationUuid": format!("org-{handle}"),
        "emailAddress": identity.email,
        "displayName": identity.display_name,
    })
}

fn to_bytes(value: &Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

fn json_part(login: &LoginParts, name: &str) -> Option<Value> {
    serde_json::from_slice(login.get(name)?).ok()
}

/// The tokens a login holds, as the fake services issued them.
pub(crate) struct Tokens {
    pub(crate) access: String,
    pub(crate) refresh: String,
    pub(crate) id: Option<String>,
}

pub(crate) fn tokens_of(app: App, login: &LoginParts) -> Tokens {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let (access, refresh, id) = match app {
        App::ClaudeCode => {
            let oauth = json_part(login, part::OAUTH).unwrap_or_default();
            (text(&oauth["accessToken"]), text(&oauth["refreshToken"]), None)
        }
        App::ClaudeDesktop => {
            let oauth = json_part(login, part::OAUTH).unwrap_or_default();
            let first = oauth.as_object().and_then(|entries| entries.values().next().cloned());
            (first.and_then(|entry| text(&entry["token"])), None, None)
        }
        App::Codex => {
            let tokens = json_part(login, part::AUTH).unwrap_or_default()["tokens"].clone();
            (
                text(&tokens["access_token"]),
                text(&tokens["refresh_token"]),
                text(&tokens["id_token"]),
            )
        }
    };
    Tokens {
        access: access.unwrap_or_default(),
        refresh: refresh.unwrap_or_default(),
        id,
    }
}
