//! Reading usage: reusing recent readings, renewing expired saved logins, calling the services in
//! parallel, and marking logins the service rejects.

use std::borrow::Cow;
use std::collections::BTreeMap;

use hotswap_core::login::{access_expired, token_expiry};
use hotswap_core::model::{AccountKey, App, SignedOutReason};
use hotswap_core::service::{
    self, CallError, USAGE_RETRY_DELAY, renewal_may_have_ended_tokens, renewal_rejected, retries_usage,
};
use hotswap_core::time::{format_time, shift};
use hotswap_core::usage::cache::{Freshness, Read};
use hotswap_core::usage::{UsageRead, UsageReport};
use jiff::Timestamp;

use crate::accounts::capture::{Active, KnownLogin};
use crate::accounts::switch::RunCheck;
use crate::engine::{Engine, Failure};
use crate::join::join_all;
use crate::login::Login;
use crate::ports::{Anthropic, Clock, OpenAi, Ports, Vault};

/// Each read login's usage, by app and account.
pub(crate) type Reads = BTreeMap<(App, AccountKey), Read>;

/// A saved login to call a service with.
pub(super) struct Job<'a> {
    app: App,
    key: AccountKey,
    /// The app's active login, to call with when it is this account's. The app renews it, so hotswap
    /// never does.
    active: Option<&'a Active>,
    renewal: Renewal,
}

impl<'a> Job<'a> {
    pub(super) fn new(app: App, key: AccountKey, active: Option<&'a Active>, renewal: Renewal) -> Self {
        Self {
            app,
            key,
            active,
            renewal,
        }
    }
}

/// Whether a read may renew a saved login whose access token has expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Renewal {
    Allowed,
    /// The read is for a switch that can't go ahead, so a renewal would end a refresh token for nothing.
    Withheld,
}

/// How a call for usage went.
enum Fetched {
    Called(Result<UsageReport, CallError>),
    /// No token can be used: the in-use login's has expired, or the desktop app has no unexpired one.
    NoUsableToken,
    /// The saved login's renewal was refused, so it has expired.
    LoginExpired,
    /// The read couldn't be made, for a reason the log gets.
    Failed(String),
}

/// Why a saved login couldn't be renewed.
pub(super) enum RenewFailure {
    Expired,
    /// The service didn't renew it, so the saved login still works.
    Failed(String),
    /// The service issued new tokens, or may have, which end the saved ones, but they couldn't be read,
    /// applied, or saved.
    Lost(Failure),
}

impl<P: Ports> Engine<P> {
    /// Reads usage for each target, reusing recent readings as `freshness` allows. `actives` holds the
    /// apps' active logins, to tell which saved login is in use.
    pub(crate) async fn read_usage(
        &mut self,
        targets: Vec<(App, AccountKey)>,
        actives: &BTreeMap<App, Active>,
        freshness: Freshness,
    ) -> Reads {
        self.read_usage_renewing(targets, actives, freshness, Renewal::Allowed)
            .await
    }

    /// Checks whether the app runs, then reads usage for the app's `targets` to choose a switch's target. When
    /// a switch can't go ahead on the check, the read renews no saved login, so nothing is renewed for it.
    pub(crate) async fn read_to_switch(
        &mut self,
        app: App,
        targets: Vec<(App, AccountKey)>,
        actives: &BTreeMap<App, Active>,
    ) -> (Reads, RunCheck) {
        let check = self.check_runs(app).await;
        let renewal = if check.passed() {
            Renewal::Allowed
        } else {
            Renewal::Withheld
        };
        let reads = self
            .read_usage_renewing(targets, actives, Freshness::Recent, renewal)
            .await;
        (reads, check)
    }

    /// Every saved login of the app, for a usage read.
    pub(crate) fn usage_targets(&self, app: App) -> Vec<(App, AccountKey)> {
        self.state
            .logins(app)
            .map(|(saved, _)| (app, saved.account.key.clone()))
            .collect()
    }

    /// The cached usage of the app's saved logins other than the active one, for a check that has read the
    /// active one's and now compares it with the rest to choose a switch's target.
    pub(crate) async fn read_others(
        &mut self,
        app: App,
        active: &AccountKey,
        actives: &BTreeMap<App, Active>,
    ) -> (Reads, RunCheck) {
        let others = self
            .usage_targets(app)
            .into_iter()
            .filter(|(_, other)| other != active)
            .collect();
        self.read_to_switch(app, others, actives).await
    }

    /// Reads usage as [`Engine::read_usage`] does, renewing expired saved logins as `renewal` allows.
    async fn read_usage_renewing(
        &mut self,
        targets: Vec<(App, AccountKey)>,
        actives: &BTreeMap<App, Active>,
        freshness: Freshness,
        renewal: Renewal,
    ) -> Reads {
        let now = self.now();
        let mut reads = Reads::new();
        let mut jobs = Vec::new();
        for (app, key) in targets {
            let Some(saved) = self.state.login(app, &key) else {
                continue;
            };
            if let Some(read) = saved.usage.lookup(freshness, now) {
                self.debug(|| format!("{app}: usage for {}: {}", self.label(app, &key), describe(&read)));
                reads.insert((app, key), read);
            } else {
                jobs.push(Job::new(app, key, actives.get(&app), renewal));
            }
        }
        let fetched = join_all(jobs.iter().map(|job| fetch(&*self.ports, job))).await;
        for (job, (fetched, renewed)) in jobs.into_iter().zip(fetched) {
            // The renewal stands whatever the call it was for answered.
            if let Some(renewed) = &renewed {
                self.record_renewal(job.app, &job.key, renewed);
            }
            let read = self.record(job.app, &job.key, fetched);
            reads.insert((job.app, job.key), read);
        }
        reads
    }

    /// Remembers a call's outcome and applies its marks: a rejection signs the login out, and a live
    /// reading clears the mark.
    fn record(&mut self, app: App, key: &AccountKey, fetched: Fetched) -> Read {
        let now = self.now();
        let name = self.label(app, key);
        let usage_read = match fetched {
            Fetched::Called(result) => {
                let error = result.as_ref().err().map(ToString::to_string);
                let usage_read = service::usage_read(result, now);
                // Rate limits and rejections get their own log lines.
                if usage_read == UsageRead::Unknown
                    && let Some(error) = error
                {
                    self.log(&format!("{app}: couldn't read usage for {name}: {error}"));
                }
                Some(usage_read)
            }
            Fetched::NoUsableToken => None,
            Fetched::LoginExpired => {
                self.mark_signed_out(app, key, SignedOutReason::Expired);
                return Read::Rejected;
            }
            Fetched::Failed(reason) => {
                self.log(&format!("{app}: couldn't read usage for {name}: {reason}"));
                Some(UsageRead::Unknown)
            }
        };
        if let Some(UsageRead::RateLimitedUntil(until)) = usage_read {
            let tz = self.ports.clock().time_zone();
            self.log(&format!(
                "{app}: usage for {name} is rate-limited until {}",
                format_time(until, now, &tz)
            ));
        }
        let read = match (usage_read, self.state.login_mut(app, key)) {
            (Some(usage_read), Some(saved)) => saved.usage.record(usage_read, now),
            _ => Read::Unknown,
        };
        match read {
            Read::Fresh(_) => {
                self.clear_signed_out(app, key);
                self.fresh_reading(app, key);
            }
            Read::Rejected => self.mark_signed_out(app, key, SignedOutReason::Rejected),
            Read::Reused(_) | Read::StandIn(_) | Read::Unknown => {}
        }
        self.debug(|| format!("{app}: usage for {name}: {}", describe(&read)));
        read
    }

    /// Records what renewing a saved login changed: its new expiry, and that renewing it works again. The
    /// renewal saved the login itself.
    pub(super) fn record_renewal(&mut self, app: App, key: &AccountKey, renewed: &Login) {
        if let Some(saved) = self.state.login_mut(app, key) {
            saved.meta.expires_at = renewed.refresh_expires_at();
            saved.meta.renewal_failed = None;
        }
    }
}

fn describe(read: &Read) -> String {
    match read {
        Read::Fresh(reading) => format!("fresh ({})", reading.report.usage),
        Read::Reused(reading) => format!("reused ({})", reading.report.usage),
        Read::StandIn(reading) => format!("standing in ({})", reading.report.usage),
        Read::Unknown => String::from("unknown"),
        Read::Rejected => String::from("rejected"),
    }
}

/// One login's usage call, with only the ports borrowed so several run at once, and the saved login when
/// it was renewed for the call.
async fn fetch<P: Ports>(ports: &P, job: &Job<'_>) -> (Fetched, Option<Login>) {
    match calling_login(ports, job).await {
        Ok(calling) => {
            let fetched = call_usage(ports, &calling.login, ports.clock().now()).await;
            (fetched, calling.renewed.then(|| calling.login.into_owned()))
        }
        Err(Uncallable::NoUsableToken) => (Fetched::NoUsableToken, None),
        Err(Uncallable::Expired) => (Fetched::LoginExpired, None),
        Err(Uncallable::Failed(reason)) => (Fetched::Failed(reason), None),
    }
}

/// The login to call a service with for a saved account.
pub(super) struct Calling<'a> {
    pub(super) login: Cow<'a, Login>,
    /// The saved login was renewed for the call, and saved; its state is the caller's to record.
    pub(super) renewed: bool,
}

/// Why a saved account's login can't be called with.
pub(super) enum Uncallable {
    /// Its access token has expired, and hotswap doesn't renew it: the app uses it, or may, and renews it
    /// itself, or it is read for a switch that can't go ahead.
    NoUsableToken,
    /// Its renewal was refused.
    Expired,
    /// It couldn't be read or renewed, for a reason the log gets.
    Failed(String),
}

/// The login to call the services with for a saved account: the app's active login when it is the
/// account's, else the saved login, renewed first when its access token has expired.
pub(super) async fn calling_login<'a, P: Ports>(ports: &P, job: &Job<'a>) -> Result<Calling<'a>, Uncallable> {
    let now = ports.clock().now();
    let saved = match ports.vault().get(job.app, &job.key).await {
        Ok(Some(stored)) => Login::parse(job.app, stored)
            .map_err(|error| Uncallable::Failed(format!("the saved login can't be read: {error}")))?,
        Ok(None) => return Err(Uncallable::Failed(String::from("the saved login is missing"))),
        Err(error) => return Err(Uncallable::Failed(format!("couldn't read the saved login: {error}"))),
    };
    // A saved login with the app's current refresh token is in use, even when hotswap can't name the
    // active account.
    let in_use = match job.active {
        Some(Active::Known(known)) if known.key == job.key => Some(&known.login),
        Some(Active::Known(KnownLogin { login, .. }) | Active::Unidentified(login)) => {
            Some(login).filter(|login| login.shares_refresh_token(&saved))
        }
        Some(Active::None | Active::Unreadable) | None => None,
    };
    match in_use {
        Some(active) if access_expired(job.app, access_expiry(ports, active), now) => Err(Uncallable::NoUsableToken),
        Some(active) => Ok(Calling {
            login: Cow::Borrowed(active),
            renewed: false,
        }),
        // A renewal would end the refresh token the app may hold in a login that can't be read, signing it
        // out, or would be for a switch that can't go ahead.
        None if (matches!(job.active, Some(Active::Unreadable)) || job.renewal == Renewal::Withheld)
            && access_expired(job.app, access_expiry(ports, &saved), now) =>
        {
            Err(Uncallable::NoUsableToken)
        }
        None => match renew_if_expired(ports, &job.key, &saved).await {
            Ok(Some(renewed)) => Ok(Calling {
                login: Cow::Owned(renewed),
                renewed: true,
            }),
            Ok(None) => Ok(Calling {
                login: Cow::Owned(saved),
                renewed: false,
            }),
            Err(RenewFailure::Expired) => Err(Uncallable::Expired),
            Err(RenewFailure::Failed(reason)) => Err(Uncallable::Failed(reason)),
            Err(RenewFailure::Lost(failure)) => Err(Uncallable::Failed(failure.to_string())),
        },
    }
}

async fn call_usage<P: Ports>(ports: &P, login: &Login, now: Timestamp) -> Fetched {
    match login {
        Login::ClaudeCode(code) => {
            Fetched::Called(retrying(ports.clock(), || ports.anthropic().usage(&code.access_token)).await)
        }
        Login::Codex(codex) => match &codex.workspace {
            Some(workspace) => {
                Fetched::Called(retrying(ports.clock(), || ports.openai().usage(&codex.access_token, workspace)).await)
            }
            None => Fetched::Failed(String::from("the login names no ChatGPT workspace")),
        },
        // Each token may be rejected on its own; the login is signed out only when all of them are.
        Login::ClaudeDesktop(desktop) => {
            let mut rejection = None;
            for token in desktop.tokens_to_try(now) {
                match retrying(ports.clock(), || ports.anthropic().usage(token)).await {
                    Err(error) if error.is_rejection() => rejection = Some(error),
                    result => return Fetched::Called(result),
                }
            }
            rejection.map_or(Fetched::NoUsableToken, |error| Fetched::Called(Err(error)))
        }
    }
}

/// Calls once more after a pause when the failure might pass.
async fn retrying<F: Future<Output = Result<UsageReport, CallError>>>(
    clock: &impl Clock,
    call: impl Fn() -> F,
) -> Result<UsageReport, CallError> {
    match call().await {
        Err(error) if retries_usage(&error) => {
            clock.sleep_until(shift(clock.now(), USAGE_RETRY_DELAY)).await;
            call().await
        }
        result => result,
    }
}

/// When the login's access token expires, when that is known.
fn access_expiry<P: Ports>(ports: &P, login: &Login) -> Option<Timestamp> {
    match login {
        Login::ClaudeCode(code) => code.expires_at,
        Login::Codex(codex) => ports
            .openai()
            .claims(&codex.access_token)
            .and_then(|claims| token_expiry(&claims)),
        Login::ClaudeDesktop(_) => None,
    }
}

/// The saved login renewed, when its access token has expired; `None` when it needn't be.
pub(super) async fn renew_if_expired<P: Ports>(
    ports: &P,
    key: &AccountKey,
    login: &Login,
) -> Result<Option<Login>, RenewFailure> {
    if !access_expired(login.app(), access_expiry(ports, login), ports.clock().now()) {
        return Ok(None);
    }
    renew(ports, key, login).await.map(Some)
}

/// The saved login renewed. A login without a refresh token, as the desktop app's always are, can't be
/// renewed, so it has expired. The old refresh token stops working once the new tokens arrive, so the
/// renewed login is saved before anything else happens.
pub(super) async fn renew<P: Ports>(ports: &P, key: &AccountKey, login: &Login) -> Result<Login, RenewFailure> {
    let now = ports.clock().now();
    let Some(refresh_token) = login.refresh_token() else {
        return Err(RenewFailure::Expired);
    };
    let tokens = match login {
        Login::Codex(_) => ports.openai().renew(refresh_token).await,
        Login::ClaudeCode(code) => ports.anthropic().renew(refresh_token, &code.scopes).await,
        Login::ClaudeDesktop(_) => return Err(RenewFailure::Expired),
    };
    let tokens = match tokens {
        Ok(tokens) => tokens,
        Err(error) if renewal_rejected(&error) => return Err(RenewFailure::Expired),
        Err(source) if renewal_may_have_ended_tokens(&source) => {
            return Err(RenewFailure::Lost(Failure::Call {
                what: "renew the login",
                source,
            }));
        }
        Err(error) => return Err(RenewFailure::Failed(format!("couldn't renew the login: {error}"))),
    };
    let renewed = match login {
        Login::ClaudeCode(code) => code.renewed(&tokens, now).map(Login::ClaudeCode),
        Login::Codex(codex) => codex.renewed(&tokens, now).map(Login::Codex),
        Login::ClaudeDesktop(_) => return Err(RenewFailure::Expired),
    }
    .map_err(|source| {
        RenewFailure::Lost(Failure::Login {
            what: "apply the renewed tokens",
            source,
        })
    })?;
    ports
        .vault()
        .put(renewed.app(), key, renewed.parts())
        .await
        .map_err(|source| {
            RenewFailure::Lost(Failure::Port {
                what: "save the renewed login",
                source,
            })
        })?;
    Ok(renewed)
}
