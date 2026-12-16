//! The fake outside world every fake port shares: the clock, files, saved logins, the apps' active
//! logins, the services and their accounts, and the apps' processes. Tests script it and read it back.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use hotswap_core::login::Identity;
use hotswap_core::model::{AccountKey, App, Service};
use hotswap_core::service::CallError;
use hotswap_core::setup::Setup;
use hotswap_core::usage::resets::{Resets, SpendAnswer};
use hotswap_core::usage::{FableAllowance, Usage, Window};
use hotswap_engine::login::part;
use hotswap_engine::ports::{LoginParts, StoreFile};
use hotswap_engine::{Event, EventSender};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Map, Value, json};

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

/// The limit Codex names in a rollout when a turn reaches its usage limit.
pub(crate) const RATE_LIMIT_REACHED: &str = "rate_limit_reached";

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
    /// The app was opened in the background, without a window.
    OpenHidden(App),
    RestartDaemon,
    /// Codex's daemon was asked to continue a thread with a message.
    ContinuedThread {
        thread: String,
        message: String,
    },
    WroteLogin(App),
    ClearedLogin(App),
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
    /// The transcripts the engine watches now, and where it hears of their writes.
    pub(crate) transcript_watch: RefCell<Option<(BTreeSet<PathBuf>, EventSender)>>,
    /// The next change to the transcripts watched fails.
    pub(crate) transcript_watch_fails: Cell<bool>,
    /// The processes the fake OS reports, by pid, each with the environment it started with.
    pub(crate) processes: RefCell<BTreeMap<u32, BTreeMap<String, String>>>,
    /// The command lines of the processes the fake OS reports, by pid.
    pub(crate) command_lines: RefCell<BTreeMap<u32, Vec<String>>>,
    pub(crate) transcripts: RefCell<BTreeMap<PathBuf, Vec<u8>>>,
    /// Whether the desktop app's cookies hold a claude.ai session; `None` until a test says.
    pub(crate) chat_session: Cell<Option<bool>>,
    /// Codex's daemon fails to continue threads.
    pub(crate) continue_fails: Cell<bool>,
    /// Claude Code logins carry no refresh token expiry, as when the app doesn't report one.
    pub(crate) refresh_expiry_unknown: Cell<bool>,
    /// The apps whose login can't be written.
    pub(crate) unwritable_logins: RefCell<BTreeSet<App>>,
    /// Saving a login to the vault fails.
    pub(crate) vault_unwritable: Cell<bool>,
    /// Saving `state.json` or `settings.json` fails.
    pub(crate) store_unwritable: Cell<bool>,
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
    /// Claude Code's `~/.claude.json`, or `None` while it doesn't exist.
    pub(crate) claude_config: RefCell<Option<Map<String, Value>>>,
    /// Claude Code holds its lock on `~/.claude.json`, so nothing else can write it.
    pub(crate) claude_config_locked: Cell<bool>,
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
    pub(crate) running: Running,
    pub(crate) refuses_to_quit: bool,
    pub(crate) restore_fails: bool,
    /// Asking whether the app runs fails.
    pub(crate) check_fails: bool,
}

/// Whether an app runs, and how.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Running {
    #[default]
    No,
    WithWindow,
    /// With no window on screen, such as the Codex app in the menu bar.
    Windowless,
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
            transcript_watch: RefCell::default(),
            transcript_watch_fails: Cell::new(false),
            processes: RefCell::default(),
            command_lines: RefCell::default(),
            transcripts: RefCell::default(),
            chat_session: Cell::new(None),
            continue_fails: Cell::new(false),
            refresh_expiry_unknown: Cell::new(false),
            unwritable_logins: RefCell::default(),
            vault_unwritable: Cell::new(false),
            store_unwritable: Cell::new(false),
            stalled_logins: RefCell::default(),
            setups: RefCell::default(),
            sign_in_homes: RefCell::default(),
            sign_in_homes_made: Cell::new(0),
            issued: Cell::new(0),
            secrets: RefCell::default(),
            claude_config: RefCell::new(Some(Map::new())),
            claude_config_locked: Cell::new(false),
        }
    }

    /// Claude Code's `~/.claude.json`, or `None` while it doesn't exist.
    pub fn claude_config(&self) -> Option<Value> {
        self.claude_config.borrow().clone().map(Value::Object)
    }

    /// Replaces Claude Code's `~/.claude.json`, as Claude Code saves its own copy; `None` removes it.
    ///
    /// # Panics
    ///
    /// Panics when `config` isn't an object.
    pub fn set_claude_config(&self, config: Option<Value>) {
        let config = config.map(|config| match config {
            Value::Object(config) => config,
            other => panic!("~/.claude.json must be an object, not {other}"),
        });
        *self.claude_config.borrow_mut() = config;
    }

    /// Claude Code takes or releases its lock on `~/.claude.json`.
    pub fn lock_claude_config(&self, locked: bool) {
        self.claude_config_locked.set(locked);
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

    /// Claude Code logins issued from now on carry no refresh token expiry, so hotswap has none to renew them
    /// by.
    pub fn hide_refresh_expiry(&self) {
        self.refresh_expiry_unknown.set(true);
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
                        "refreshTokenExpiresAt": (!self.refresh_expiry_unknown.get())
                            .then(|| (self.now() + REFRESH_LIFETIME).as_millisecond()),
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

    /// The app's login becomes `login`, as when the app writes its files by itself. Nothing is notified.
    pub fn set_active_login(&self, app: App, login: LoginParts) {
        self.active.borrow_mut().insert(app, login);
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

    /// The app is running, with a window on screen.
    pub fn open_app(&self, app: App) {
        self.apps.borrow_mut().entry(app).or_default().running = Running::WithWindow;
    }

    /// The app keeps running after its window closed, as the Codex app does in the menu bar.
    pub fn close_window(&self, app: App) {
        self.apps.borrow_mut().entry(app).or_default().running = Running::Windowless;
    }

    pub(crate) fn shows_window(&self, app: App) -> bool {
        self.running(app) == Running::WithWindow
    }

    pub fn app_running(&self, app: App) -> bool {
        self.running(app) != Running::No
    }

    fn running(&self, app: App) -> Running {
        self.apps
            .borrow()
            .get(&app)
            .map_or(Running::No, |process| process.running)
    }

    /// The app ignores requests to quit.
    pub fn refuse_quit(&self, app: App) {
        self.apps.borrow_mut().entry(app).or_default().refuses_to_quit = true;
    }

    /// Asking the OS whether the app runs fails from now on.
    pub fn fail_running_checks(&self, app: App) {
        self.apps.borrow_mut().entry(app).or_default().check_fails = true;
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

    /// Saving or deleting a login in the vault fails from now on.
    pub fn fail_vault_writes(&self) {
        self.vault_unwritable.set(true);
    }

    /// Saving `state.json` or `settings.json` fails from now on, as on a full disk.
    pub fn fail_store_writes(&self) {
        self.store_unwritable.set(true);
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

    /// Adds a process the fake OS reports, with the environment it started with.
    pub fn add_process(&self, pid: u32, env: impl IntoIterator<Item = (String, String)>) {
        self.processes.borrow_mut().insert(pid, env.into_iter().collect());
    }

    /// Starts a process the fake OS reports, with this command line.
    pub fn start_process(&self, pid: u32, command_line: &[&str]) {
        let args = command_line.iter().map(|&arg| arg.to_owned()).collect();
        self.command_lines.borrow_mut().insert(pid, args);
    }

    /// Ends a process started with [`World::start_process`].
    pub fn end_process(&self, pid: u32) {
        self.command_lines.borrow_mut().remove(&pid);
    }

    /// Where a session's transcript is.
    pub fn transcript_path(session: &str) -> PathBuf {
        PathBuf::from(format!("/fake/transcripts/{session}.jsonl"))
    }

    /// The session adds one entry, a line of JSON, to its transcript, and the transcript watch reports it
    /// when the engine watches that transcript.
    pub fn append_transcript(&self, session: &str, line: &str) {
        let path = Self::transcript_path(session);
        let mut transcripts = self.transcripts.borrow_mut();
        let transcript = transcripts.entry(path.clone()).or_default();
        transcript.extend_from_slice(line.as_bytes());
        transcript.push(b'\n');
        if let Some((watched, events)) = &*self.transcript_watch.borrow()
            && watched.contains(&path)
        {
            // The scenario holds the receiver for as long as the world exists.
            let _ = events.send(Event::TranscriptsWritten(vec![path]));
        }
    }

    /// The next transcript watch fails to watch its last file, as when the system runs out of watches.
    pub fn fail_next_transcript_watch(&self) {
        self.transcript_watch_fails.set(true);
    }

    /// The transcripts the engine watches now.
    pub fn watched_transcripts(&self) -> BTreeSet<PathBuf> {
        self.transcript_watch
            .borrow()
            .as_ref()
            .map(|(watched, _)| watched.clone())
            .unwrap_or_default()
    }

    /// Where a Codex thread's rollout is: in the folder of the day the thread started.
    pub fn rollout_path(thread: &str) -> PathBuf {
        Self::rollout_named(&format!("rollout-2026-11-07T12-00-00-{thread}.jsonl"))
    }

    /// Where a file of this name is in Codex's rollouts folder, in the folder of a day.
    pub fn rollout_named(file_name: &str) -> PathBuf {
        PathBuf::from(format!("{CODEX_ROLLOUTS}/2026/11/07/{file_name}"))
    }

    /// Codex adds one entry, a line of JSON, to the thread's rollout, and the rollout watch reports it.
    pub fn append_rollout(&self, thread: &str, line: &str) {
        self.append_to_rollout(&Self::rollout_path(thread), line);
    }

    /// Codex adds one entry, a line of JSON, to the file at `path` in its rollouts folder, and the rollout
    /// watch reports it.
    pub fn append_to_rollout(&self, path: &Path, line: &str) {
        let path = path.to_path_buf();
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
        "organizationName": format!("Org {handle}"),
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
