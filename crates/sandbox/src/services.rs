//! Fake Anthropic and OpenAI servers on one local port. They answer the profile, usage, and token calls
//! from a set of fake accounts, which a test holds in memory or the live sandbox keeps in a file.
//!
//! Every token names its account by handle: Anthropic's are `a-<handle>` and `r-<handle>`, OpenAI's are
//! `ca-<handle>` and `cr-<handle>`, and an OpenAI workspace is `w-<handle>`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use hotswap_core::model::Service;
use hotswap_core::service::status;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tiny_http::{Header, Server};

/// How long a new account's windows run before they reset.
const FIVE_HOUR_RESET: SignedDuration = SignedDuration::from_hours(2);
const WEEKLY_RESET: SignedDuration = SignedDuration::from_hours(72);
/// How long each of ChatGPT's usage windows lasts.
const FIVE_HOUR_WINDOW: SignedDuration = SignedDuration::from_hours(5);
const WEEKLY_WINDOW: SignedDuration = SignedDuration::from_hours(7 * 24);
/// How long renewed tokens last.
const TOKEN_LIFETIME_SECS: i64 = 8 * 60 * 60;
/// How long a renewed Claude Code refresh token lasts.
const REFRESH_LIFETIME_SECS: i64 = crate::REFRESH_LIFETIME.as_secs();
/// Anthropic's names for its windows, which a reset names the windows it clears by.
pub(crate) const FIVE_HOUR_NAME: &str = "five_hour";
pub(crate) const SEVEN_DAY_NAME: &str = "seven_day";
/// Anthropic's answer when the account holds none of the reset it was asked to spend.
pub(crate) const UNAVAILABLE: &str = "unavailable";

/// One account at a fake service.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FakeAccount {
    pub service: Service,
    pub handle: String,
    pub email: String,
    pub five_hour: FakeWindow,
    pub weekly: FakeWindow,
    /// Usage calls get a `429` until then.
    #[serde(default)]
    pub rate_limited_until: Option<Timestamp>,
    /// Every call with the account's tokens is refused, as for a login that was signed out elsewhere.
    #[serde(default)]
    pub rejected: bool,
    /// The account's banked resets: Anthropic's grants, or Codex's credits.
    #[serde(default)]
    pub resets: Vec<FakeReset>,
}

/// One grant of banked resets. At Codex, each is one credit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FakeReset {
    pub id: String,
    /// The service's type, such as `full`, `session`, or `codex_rate_limits`.
    pub kind: String,
    pub count: u32,
    /// The service's names for the windows it clears, such as `five_hour`.
    pub clears: Vec<String>,
    /// Why it can't be used now, such as `cooldown`; `None` when it can.
    pub blocked: Option<String>,
    pub expires_at: Option<Timestamp>,
}

impl FakeReset {
    /// A reset that clears both windows and can be used now.
    pub fn full(id: &str, kind: &str, count: u32) -> Self {
        Self {
            id: id.to_owned(),
            kind: kind.to_owned(),
            count,
            clears: vec![String::from(FIVE_HOUR_NAME), String::from(SEVEN_DAY_NAME)],
            blocked: None,
            expires_at: None,
        }
    }
}

/// One usage window. Once its reset time passes, it reads as unused with no reset time.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FakeWindow {
    pub used: f64,
    pub resets_at: Option<Timestamp>,
}

impl FakeWindow {
    fn at(self, now: Timestamp) -> Self {
        match self.resets_at {
            Some(at) if at <= now => Self {
                used: 0.0,
                resets_at: None,
            },
            _ => self,
        }
    }
}

impl FakeAccount {
    /// An unused account whose windows reset in two hours and three days.
    pub fn new(service: Service, handle: &str, email: &str, now: Timestamp) -> Self {
        let window = |reset| FakeWindow {
            used: 0.0,
            resets_at: Some(now + reset),
        };
        Self {
            service,
            handle: handle.to_owned(),
            email: email.to_owned(),
            five_hour: window(FIVE_HOUR_RESET),
            weekly: window(WEEKLY_RESET),
            rate_limited_until: None,
            rejected: false,
            resets: Vec::new(),
        }
    }

    /// Spends one of the reset `id` when it can be used now, clearing the windows it clears. Returns the
    /// reset, or why none was spent.
    fn spend(&mut self, id: &str) -> Result<FakeReset, String> {
        let reset = self
            .resets
            .iter_mut()
            .find(|reset| reset.id == id && reset.count > 0)
            .ok_or_else(|| String::from(UNAVAILABLE))?;
        if let Some(blocked) = &reset.blocked {
            return Err(blocked.clone());
        }
        reset.count -= 1;
        let spent = reset.clone();
        for window in &spent.clears {
            let unused = FakeWindow {
                used: 0.0,
                resets_at: None,
            };
            match window.as_str() {
                FIVE_HOUR_NAME => self.five_hour = unused,
                SEVEN_DAY_NAME => self.weekly = unused,
                _ => {}
            }
        }
        Ok(spent)
    }
}

/// The fake services' accounts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FakeAccounts {
    accounts: Vec<FakeAccount>,
}

impl FakeAccounts {
    /// The accounts saved at `path`; none when it doesn't exist.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be read or isn't a saved set of accounts.
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    /// Saves the accounts at `path` atomically, so the server never reads half a file.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let temp = path.with_extension("tmp");
        fs::write(&temp, serde_json::to_vec_pretty(self).map_err(io::Error::other)?)?;
        fs::rename(temp, path)
    }

    pub fn iter(&self) -> impl Iterator<Item = &FakeAccount> {
        self.accounts.iter()
    }

    pub fn get(&self, service: Service, handle: &str) -> Option<&FakeAccount> {
        self.accounts
            .iter()
            .find(|account| account.service == service && account.handle == handle)
    }

    pub fn get_mut(&mut self, service: Service, handle: &str) -> Option<&mut FakeAccount> {
        self.accounts
            .iter_mut()
            .find(|account| account.service == service && account.handle == handle)
    }

    /// Adds the account, or replaces the one with its service and handle.
    pub fn put(&mut self, account: FakeAccount) {
        match self.get_mut(account.service, &account.handle) {
            Some(existing) => *existing = account,
            None => self.accounts.push(account),
        }
    }

    /// Sets the account's usage at both services, adding it where it is missing. The windows reset in two
    /// hours and three days.
    pub fn set_usage(&mut self, handle: &str, five_hour: f64, weekly: f64, now: Timestamp) {
        for service in [Service::Anthropic, Service::OpenAi] {
            let mut account = FakeAccount::new(service, handle, &format!("{handle}@example.com"), now);
            account.five_hour.used = five_hour;
            account.weekly.used = weekly;
            // The banked resets are the account's own, whatever its usage.
            if let Some(existing) = self.get(service, handle) {
                account.resets.clone_from(&existing.resets);
            }
            self.put(account);
        }
    }
}

/// Where the servers find the accounts on each call.
#[derive(Debug, Clone)]
pub enum AccountSource {
    Memory(Arc<Mutex<FakeAccounts>>),
    /// A file that another process changes; it is read again on every call.
    File(PathBuf),
}

impl AccountSource {
    fn load(&self) -> io::Result<FakeAccounts> {
        match self {
            AccountSource::Memory(accounts) => Ok(accounts.lock().unwrap_or_else(PoisonError::into_inner).clone()),
            AccountSource::File(path) => FakeAccounts::load(path),
        }
    }

    /// Changes the accounts, as a spend does, and keeps the change.
    fn update<T>(&self, change: impl FnOnce(&mut FakeAccounts) -> T) -> io::Result<T> {
        match self {
            AccountSource::Memory(accounts) => Ok(change(&mut accounts.lock().unwrap_or_else(PoisonError::into_inner))),
            AccountSource::File(path) => {
                let mut accounts = FakeAccounts::load(path)?;
                let result = change(&mut accounts);
                accounts.save(path)?;
                Ok(result)
            }
        }
    }
}

/// The fake Anthropic and OpenAI, on one local port. They stop when dropped.
pub struct FakeServices {
    server: Arc<Server>,
    pub url: String,
}

impl FakeServices {
    /// Starts the servers on a free local port, answering in the background.
    ///
    /// # Errors
    ///
    /// Returns an error when no local port can be opened.
    pub fn start(source: AccountSource) -> io::Result<Self> {
        let server = Arc::new(Server::http("127.0.0.1:0").map_err(io::Error::other)?);
        let address = server
            .server_addr()
            .to_ip()
            .ok_or_else(|| io::Error::other("the server has no IP address"))?;
        let requests = Arc::clone(&server);
        thread::spawn(move || {
            while let Ok(request) = requests.recv() {
                respond(request, &source);
            }
        });
        Ok(Self {
            server,
            url: format!("http://{address}"),
        })
    }
}

impl Drop for FakeServices {
    fn drop(&mut self) {
        self.server.unblock();
    }
}

fn respond(mut request: tiny_http::Request, source: &AccountSource) {
    let mut body = String::new();
    // A body that can't be read reads as empty, which no call accepts.
    let _ = request.as_reader().read_to_string(&mut body);
    let header = |name: &str| {
        request
            .headers()
            .iter()
            .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
            .map(|h| h.value.as_str().to_owned())
    };
    let call = Call {
        path: request.url().to_owned(),
        bearer: header("authorization").and_then(|value| value.strip_prefix("Bearer ").map(str::to_owned)),
        workspace: header("chatgpt-account-id"),
        body,
    };
    let now = Timestamp::now();
    let answered = if is_spend(&call.path) {
        source.update(|accounts| spend(&call, accounts))
    } else {
        source.load().map(|accounts| answer(&call, &accounts, now))
    };
    let answer = answered
        .unwrap_or_else(|error| Answer::new(status::INTERNAL_SERVER_ERROR, json!({"error": error.to_string()})));
    let mut response = tiny_http::Response::from_string(answer.body.to_string()).with_status_code(answer.status);
    for (name, value) in [("content-type", "application/json".to_owned())]
        .into_iter()
        .chain(answer.retry_after.map(|secs| ("retry-after", secs.to_string())))
    {
        if let Ok(header) = Header::from_bytes(name, value) {
            response.add_header(header);
        }
    }
    // A client that hung up needs no answer.
    let _ = request.respond(response);
}

/// One call to the fake services.
struct Call {
    path: String,
    bearer: Option<String>,
    workspace: Option<String>,
    body: String,
}

impl Call {
    fn refresh_token(&self) -> Option<String> {
        self.body_text("refresh_token")
    }

    fn body_text(&self, field: &str) -> Option<String> {
        let body: Value = serde_json::from_str(&self.body).ok()?;
        body[field].as_str().map(str::to_owned)
    }
}

const CONSUME: &str = "/backend-api/wham/rate-limit-reset-credits/consume";

fn is_spend(path: &str) -> bool {
    path == CONSUME || (path.starts_with("/api/organizations/") && path.ends_with("/reset_rate_limits"))
}

/// Spends a banked reset as each service does, changing the account.
fn spend(call: &Call, accounts: &mut FakeAccounts) -> Answer {
    let refused = Answer::new(status::UNAUTHORIZED, json!({"error": "unknown or revoked token"}));
    let (service, token, prefix, field) = if call.path == CONSUME {
        (Service::OpenAi, call.workspace.as_deref(), "w-", "credit_id")
    } else {
        (Service::Anthropic, call.bearer.as_deref(), "a-", "grant_id")
    };
    let Some(account) = token
        .and_then(|token| token.strip_prefix(prefix))
        .and_then(|handle| accounts.get_mut(service, handle))
        .filter(|account| !account.rejected)
    else {
        return refused;
    };
    let id = call.body_text(field).unwrap_or_default();
    let spent = account.spend(&id);
    let left: u32 = account.resets.iter().map(|reset| reset.count).sum();
    match (service, spent) {
        (Service::Anthropic, Ok(reset)) => {
            Answer::ok(json!({"result": "reset", "resets_left": left, "cleared": reset.clears}))
        }
        (Service::Anthropic, Err(why)) => Answer::ok(json!({"result": why, "reason": why, "resets_left": left})),
        (Service::OpenAi, Ok(_)) => Answer::ok(json!({"code": "reset", "windows_reset": 2})),
        (Service::OpenAi, Err(_)) => Answer::ok(json!({"code": "no_credit"})),
    }
}

struct Answer {
    status: u16,
    body: Value,
    retry_after: Option<i64>,
}

impl Answer {
    fn new(status: u16, body: Value) -> Self {
        Self {
            status,
            body,
            retry_after: None,
        }
    }

    fn ok(body: Value) -> Self {
        Self::new(status::OK, body)
    }
}

/// The answer to one call, from the accounts as they are at `now`.
fn answer(call: &Call, accounts: &FakeAccounts, now: Timestamp) -> Answer {
    let find = |service, token: Option<&str>, prefix: &str| {
        token
            .and_then(|token| token.strip_prefix(prefix))
            .and_then(|handle| accounts.get(service, handle))
    };
    let bearer = call.bearer.as_deref();
    let refused = Answer::new(status::UNAUTHORIZED, json!({"error": "unknown or revoked token"}));
    let bad_grant = Answer::new(status::BAD_REQUEST, json!({"error": "invalid_grant"}));
    let path = call.path.split('?').next().unwrap_or_default();
    match path {
        "/api/oauth/profile" => match usable(find(Service::Anthropic, bearer, "a-")) {
            Some(account) => Answer::ok(json!({
                "account": {"uuid": format!("u-{}", account.handle), "email": account.email, "display_name": account.handle},
                "organization": {"uuid": format!("o-{}", account.handle)},
            })),
            None => refused,
        },
        "/api/oauth/usage" => match usable(find(Service::Anthropic, bearer, "a-")) {
            Some(account) => usage(account, now, |five, week| {
                json!({
                    FIVE_HOUR_NAME: {"utilization": five.used, "resets_at": five.resets_at},
                    SEVEN_DAY_NAME: {"utilization": week.used, "resets_at": week.resets_at},
                    "cedar_ember": {"eligible": true, "grants": grants(account)},
                })
            }),
            None => refused,
        },
        "/v1/oauth/token" => match usable(find(Service::Anthropic, call.refresh_token().as_deref(), "r-")) {
            Some(account) => Answer::ok(json!({
                "access_token": format!("a-{}", account.handle),
                "refresh_token": format!("r-{}", account.handle),
                "expires_in": TOKEN_LIFETIME_SECS,
                "refresh_token_expires_in": REFRESH_LIFETIME_SECS,
            })),
            None => bad_grant,
        },
        "/backend-api/wham/usage" => match usable(find(Service::OpenAi, call.workspace.as_deref(), "w-")) {
            Some(account) => usage(account, now, |five, week| {
                let window = |window: FakeWindow, seconds: i64| {
                    json!({
                        "used_percent": window.used,
                        "limit_window_seconds": seconds,
                        "reset_at": window.resets_at.map(Timestamp::as_second),
                    })
                };
                let held = account.resets.iter().filter(|reset| reset.count > 0);
                json!({
                    "rate_limit": {
                        "primary_window": window(five, FIVE_HOUR_WINDOW.as_secs()),
                        "secondary_window": window(week, WEEKLY_WINDOW.as_secs()),
                    },
                    "rate_limit_reset_credits": {
                        "available_count": held.clone().count(),
                        "applicable_available_count": held.filter(|reset| reset.blocked.is_none()).count(),
                    },
                })
            }),
            None => refused,
        },
        "/backend-api/wham/rate-limit-reset-credits" => {
            match usable(find(Service::OpenAi, call.workspace.as_deref(), "w-")) {
                Some(account) => Answer::ok(json!({"credits": credits(account)})),
                None => refused,
            }
        }
        "/oauth/token" => match usable(find(Service::OpenAi, call.refresh_token().as_deref(), "cr-")) {
            Some(account) => Answer::ok(json!({
                "access_token": format!("ca-{}", account.handle),
                "refresh_token": format!("cr-{}", account.handle),
            })),
            None => bad_grant,
        },
        _ => Answer::new(status::NOT_FOUND, json!({"error": "not found"})),
    }
}

/// Anthropic's grants for the account's resets.
fn grants(account: &FakeAccount) -> Vec<Value> {
    account
        .resets
        .iter()
        .map(|reset| {
            json!({
                "id": reset.id,
                "type": reset.kind,
                "clears": reset.clears,
                "resets_left": reset.count,
                "paused": false,
                "starts_at": null,
                "ends_at": reset.expires_at,
                "usable_now": reset.blocked.is_none(),
                "unavailable_reason": reset.blocked,
            })
        })
        .collect()
}

/// Codex's credits for the account's resets: one each, redeemed once spent.
fn credits(account: &FakeAccount) -> Vec<Value> {
    account
        .resets
        .iter()
        .map(|reset| {
            json!({
                "id": reset.id,
                "reset_type": reset.kind,
                "status": if reset.count > 0 { "available" } else { "redeemed" },
                "expires_at": reset.expires_at,
                "title": "Rate limit reset",
            })
        })
        .collect()
}

/// The account, unless every call with its tokens is refused.
fn usable(account: Option<&FakeAccount>) -> Option<&FakeAccount> {
    account.filter(|account| !account.rejected)
}

/// A usage answer in the service's shape, or a `429` while the account is rate-limited.
fn usage(account: &FakeAccount, now: Timestamp, shape: impl FnOnce(FakeWindow, FakeWindow) -> Value) -> Answer {
    if let Some(until) = account.rate_limited_until.filter(|&until| until > now) {
        return Answer {
            retry_after: Some(until.duration_since(now).as_secs().max(1)),
            ..Answer::new(status::TOO_MANY_REQUESTS, json!({"error": "rate limited"}))
        };
    }
    Answer::ok(shape(account.five_hour.at(now), account.weekly.at(now)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(path: &str, bearer: &str) -> Call {
        Call {
            path: path.into(),
            bearer: Some(bearer.into()),
            workspace: Some(bearer.replace("ca-", "w-")),
            body: String::new(),
        }
    }

    fn accounts(now: Timestamp) -> FakeAccounts {
        let mut accounts = FakeAccounts::default();
        accounts.set_usage("work", 40.0, 10.0, now);
        accounts
    }

    #[test]
    fn usage_is_answered_in_each_services_shape() {
        let now = Timestamp::now();
        let anthropic = answer(&call("/api/oauth/usage", "a-work"), &accounts(now), now);
        assert_eq!(anthropic.status, 200);
        assert_eq!(anthropic.body["five_hour"]["utilization"], 40.0);
        let openai = answer(&call("/backend-api/wham/usage", "ca-work"), &accounts(now), now);
        assert_eq!(openai.body["rate_limit"]["secondary_window"]["used_percent"], 10.0);
    }

    #[test]
    fn a_window_past_its_reset_reads_as_unused() {
        let now = Timestamp::now();
        let mut accounts = accounts(now);
        let account = accounts.get_mut(Service::Anthropic, "work").unwrap();
        account.five_hour = FakeWindow {
            used: 100.0,
            resets_at: Some(now - SignedDuration::from_secs(1)),
        };
        let usage = answer(&call("/api/oauth/usage", "a-work"), &accounts, now);
        assert_eq!(usage.body["five_hour"], json!({"utilization": 0.0, "resets_at": null}));
    }

    #[test]
    fn a_rate_limited_account_gets_a_429_with_the_time_left() {
        let now = Timestamp::now();
        let mut accounts = accounts(now);
        accounts.get_mut(Service::Anthropic, "work").unwrap().rate_limited_until =
            Some(now + SignedDuration::from_secs(90));
        let usage = answer(&call("/api/oauth/usage", "a-work"), &accounts, now);
        assert_eq!((usage.status, usage.retry_after), (429, Some(90)));
        assert_eq!(
            answer(&call("/api/oauth/profile", "a-work"), &accounts, now).status,
            200
        );
    }

    #[test]
    fn a_rejected_account_is_refused_everywhere() {
        let now = Timestamp::now();
        let mut accounts = accounts(now);
        accounts.get_mut(Service::Anthropic, "work").unwrap().rejected = true;
        for path in ["/api/oauth/profile", "/api/oauth/usage"] {
            assert_eq!(answer(&call(path, "a-work"), &accounts, now).status, 401, "{path}");
        }
        let renew = Call {
            body: json!({"refresh_token": "r-work"}).to_string(),
            ..call("/v1/oauth/token", "")
        };
        assert_eq!(answer(&renew, &accounts, now).status, 400);
    }

    fn with_resets(now: Timestamp) -> FakeAccounts {
        let mut accounts = accounts(now);
        for service in [Service::Anthropic, Service::OpenAi] {
            let account = accounts.get_mut(service, "work").unwrap();
            account.resets = vec![
                FakeReset::full("g1", "full", 1),
                FakeReset {
                    blocked: Some("cooldown".into()),
                    ..FakeReset::full("g2", "session", 2)
                },
            ];
        }
        accounts
    }

    fn spend_call(path: &str, bearer: &str, body: &Value) -> Call {
        Call {
            body: body.to_string(),
            ..call(path, bearer)
        }
    }

    #[test]
    fn usage_lists_the_banked_resets_in_each_services_shape() {
        let now = Timestamp::now();
        let accounts = with_resets(now);
        let anthropic = answer(
            &call("/api/oauth/usage?cedar_ember=1&skip_spend=1", "a-work"),
            &accounts,
            now,
        );
        let grants = &anthropic.body["cedar_ember"]["grants"];
        assert_eq!(anthropic.body["cedar_ember"]["eligible"], true);
        assert_eq!(grants[1]["unavailable_reason"], "cooldown");
        assert_eq!(grants[1]["resets_left"], 2);
        let openai = answer(&call("/backend-api/wham/usage", "ca-work"), &accounts, now);
        assert_eq!(
            openai.body["rate_limit_reset_credits"],
            json!({"available_count": 2, "applicable_available_count": 1})
        );
        let list = answer(
            &call("/backend-api/wham/rate-limit-reset-credits", "ca-work"),
            &accounts,
            now,
        );
        assert_eq!(list.body["credits"][0]["status"], "available");
    }

    #[test]
    fn a_spend_takes_a_usable_reset_and_clears_its_windows() {
        let now = Timestamp::now();
        let mut accounts = with_resets(now);
        let path = "/api/organizations/o-work/reset_rate_limits";
        let spent = spend(&spend_call(path, "a-work", &json!({"grant_id": "g1"})), &mut accounts);
        assert_eq!(spent.body["result"], "reset");
        let account = accounts.get(Service::Anthropic, "work").unwrap();
        assert_eq!((account.five_hour.used, account.resets[0].count), (0.0, 0));
        let again = spend(&spend_call(path, "a-work", &json!({"grant_id": "g1"})), &mut accounts);
        assert_eq!(again.body["result"], "unavailable");
        let blocked = spend(&spend_call(path, "a-work", &json!({"grant_id": "g2"})), &mut accounts);
        assert_eq!(blocked.body["result"], "cooldown");
        let codex = spend(
            &spend_call(CONSUME, "ca-work", &json!({"credit_id": "g1"})),
            &mut accounts,
        );
        assert_eq!(codex.body, json!({"code": "reset", "windows_reset": 2}));
    }

    #[test]
    fn accounts_survive_a_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("services.json");
        assert_eq!(FakeAccounts::load(&path).unwrap(), FakeAccounts::default());
        let accounts = accounts(Timestamp::now());
        accounts.save(&path).unwrap();
        assert_eq!(FakeAccounts::load(&path).unwrap(), accounts);
    }
}
