//! What the daemon remembers across restarts, and how `state.json` and `settings.json` are read and
//! written. `state.json` holds no tokens: saved logins live in the vault, and identities are keyed by a
//! token's hash.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use hotswap_core::login::Identity;
use hotswap_core::model::{Account, AccountKey, AccountName, App, LoginMeta, Service, SessionId, ThreadId};
use hotswap_core::output::messages;
use hotswap_core::paths::{SETTINGS_FILE, STATE_FILE};
use hotswap_core::session::hook::HeadlessStop;
use hotswap_core::session::transcript::NoteId;
use hotswap_core::settings::{Settings, SettingsError};
use hotswap_core::switching::limit::Failure;
use hotswap_core::switching::retention::{self, is_kept};
use hotswap_core::usage::cache::UsageCache;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::ports::{PortError, Store, StoreFile};

/// Version 2 keeps signed-out reasons as codes. Require version 3 only while a
/// host owns turns. An older daemon would silently drop them and send again.
const BASE_STATE_VERSION: u32 = 2;
const CLAIM_STATE_VERSION: u32 = 3;

/// Everything the daemon remembers apart from settings and saved logins. Its public fields are the
/// outcomes a caller of `Engine::state` can read; the bookkeeping behind them stays inside the engine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Every saved account, in the order hotswap first saved it.
    pub accounts: Vec<SavedAccount>,
    apps: BTreeMap<App, AppState>,
    /// Whom an access token belongs to, keyed by the token's SHA-256 hash.
    pub(crate) identities: BTreeMap<String, CachedIdentity>,
    /// Each session's recent failures at a usage limit, by session ID.
    pub(crate) failures: BTreeMap<SessionId, Vec<Failure>>,
    /// Usage-limit notes already handled, with when.
    pub(crate) handled_notes: BTreeMap<NoteId, Timestamp>,
    /// When each session was last woken, by session ID.
    pub(crate) last_wakes: BTreeMap<SessionId, Timestamp>,
    /// Wakes left for a session's next turn end, by session ID.
    pub left_wakes: BTreeMap<SessionId, LeftWake>,
    /// Codex threads continued after a switch, by thread ID, with when.
    pub continued_threads: BTreeMap<ThreadId, Timestamp>,
    /// The limit marker each Codex thread last handled, by thread ID.
    pub(crate) handled_markers: BTreeMap<ThreadId, HandledMarker>,
    /// The latest turn each host runs itself, including unfinished recovery across a disconnect.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) client_turns: BTreeMap<ThreadId, ClientTurn>,
    /// Removed `claude-code` accounts whose approved session moves Claude Code's config may still hold.
    /// Each stays until a sync drops them, so a later sync finishes a removal whose own sync failed.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) pending_removals: BTreeSet<AccountKey>,
}

/// An account and its saved logins.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedAccount {
    #[serde(flatten)]
    pub account: Account,
    pub logins: BTreeMap<App, SavedLogin>,
}

/// What hotswap knows about one app's saved login, apart from the login itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedLogin {
    #[serde(flatten)]
    pub meta: LoginMeta,
    #[serde(default)]
    pub usage: UsageCache,
}

/// Per-app times and the account last seen active.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[expect(clippy::struct_field_names, reason = "the names are state.json's keys")]
pub(crate) struct AppState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_switch: Option<Switch>,
    /// The account the app was last seen using, so a logout can be blamed on it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_active: Option<AccountKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_early_check: Option<Timestamp>,
    /// When an account last became usable other than by a switch: a spent reset, a new login with room, or an
    /// account whose windows reset. Stalled threads continue after it as after a switch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_usable: Option<Timestamp>,
}

/// A switch: when, and to which account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Switch {
    pub(crate) at: Timestamp,
    pub(crate) to: AccountKey,
}

/// A turn's claim survives the client's connection until another turn supersedes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ClientTurn {
    pub(crate) turn: String,
    /// Two rollout files can share a thread id. Evidence from one cannot replace the other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rollout: Option<PathBuf>,
    pub(crate) claim: String,
    pub(crate) at: Timestamp,
    pub(crate) stage: ClientStage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ClientStage {
    Running,
    Waiting,
    Offered(AccountKey),
    Closed,
}

/// A Codex limit marker that was handled, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HandledMarker {
    pub(crate) id: NoteId,
    pub(crate) at: Timestamp,
    /// The rollout the marker is in, which shows whether the thread ran again since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rollout: Option<PathBuf>,
    /// The thread ran again since, some other way than a continuation, so it no longer waits for one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) ran_again: bool,
    /// The thread is a sub-agent another thread spawned, which its parent continues, never hotswap.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) subagent: bool,
}

/// A service's answer about whom a token belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CachedIdentity {
    #[serde(flatten)]
    pub(crate) identity: Identity,
    pub(crate) at: Timestamp,
}

/// A wake for a session's next turn end. It lists the headless sessions the session started that
/// stopped at a limit; with none, it is the plain wake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftWake {
    pub(crate) left_at: Timestamp,
    pub headless: Vec<HeadlessStop>,
}

impl State {
    pub(crate) fn account(&self, service: Service, key: &AccountKey) -> Option<&SavedAccount> {
        self.accounts
            .iter()
            .find(|saved| saved.account.service == service && &saved.account.key == key)
    }

    pub(crate) fn account_mut(&mut self, service: Service, key: &AccountKey) -> Option<&mut SavedAccount> {
        self.accounts
            .iter_mut()
            .find(|saved| saved.account.service == service && &saved.account.key == key)
    }

    pub(crate) fn named(&self, service: Service, name: &AccountName) -> Option<&SavedAccount> {
        self.accounts
            .iter()
            .find(|saved| saved.account.service == service && &saved.account.name == name)
    }

    /// The app's saved logins, in saved order.
    pub(crate) fn logins(&self, app: App) -> impl Iterator<Item = (&SavedAccount, &SavedLogin)> {
        self.accounts
            .iter()
            .filter(move |saved| saved.account.service == app.service())
            .filter_map(move |saved| Some((saved, saved.logins.get(&app)?)))
    }

    pub(crate) fn login(&self, app: App, key: &AccountKey) -> Option<&SavedLogin> {
        self.account(app.service(), key)?.logins.get(&app)
    }

    pub(crate) fn login_mut(&mut self, app: App, key: &AccountKey) -> Option<&mut SavedLogin> {
        self.account_mut(app.service(), key)?.logins.get_mut(&app)
    }

    pub(crate) fn app(&self, app: App) -> AppState {
        self.apps.get(&app).cloned().unwrap_or_default()
    }

    pub(crate) fn app_mut(&mut self, app: App) -> &mut AppState {
        self.apps.entry(app).or_default()
    }

    /// Drops the short-lived records whose time has passed.
    pub(crate) fn expire(&mut self, now: Timestamp) {
        self.identities
            .retain(|_, cached| is_kept(cached.at, retention::IDENTITY, now));
        for failures in self.failures.values_mut() {
            failures.retain(|failure| is_kept(failure.at, retention::FAILURE, now));
        }
        self.failures.retain(|_, failures| !failures.is_empty());
        self.handled_notes
            .retain(|_, &mut at| is_kept(at, retention::HANDLED_NOTE, now));
        self.handled_markers
            .retain(|_, marker| is_kept(marker.at, retention::HANDLED_NOTE, now));
        // A limit can arrive hours after registration. A matching marker must
        // never outlive its owner and become eligible for a standalone send.
        self.client_turns.retain(|thread, turn| {
            self.handled_markers.contains_key(thread) || is_kept(turn.at, retention::CONTINUED_THREAD, now)
        });
        self.last_wakes
            .retain(|_, &mut at| is_kept(at, retention::LAST_WAKE, now));
        self.left_wakes
            .retain(|_, wake| is_kept(wake.left_at, retention::LEFT_WAKE, now));
        for wake in self.left_wakes.values_mut() {
            wake.headless.retain(|stop| is_kept(stop.at, retention::LEFT_WAKE, now));
        }
        self.continued_threads
            .retain(|_, &mut at| is_kept(at, retention::CONTINUED_THREAD, now));
    }
}

/// Why the daemon couldn't load its files.
#[derive(Debug, Error)]
pub enum LoadError {
    #[error("couldn't read {file}: {source}")]
    Read {
        file: &'static str,
        #[source]
        source: PortError,
    },
    #[error("{file} is malformed at line {line}, column {column}")]
    Malformed {
        file: &'static str,
        line: usize,
        column: usize,
    },
    #[error("{}", messages::state_too_new(*.0))]
    TooNew(u32),
    #[error("state.json from an older hotswap (version {from}) couldn't be updated: {reason}")]
    Migration { from: u32, reason: String },
    #[error("settings.json: {0}")]
    Settings(#[from] SettingsError),
}

#[derive(Serialize)]
struct Versioned<'a> {
    version: u32,
    #[serde(flatten)]
    state: &'a State,
}

#[derive(Deserialize)]
struct Version {
    version: u32,
}

/// `state.json` as written.
///
/// # Errors
///
/// Returns an error only if the state can't be represented as JSON, which its types rule out.
pub(crate) fn encode_state(state: &State) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec_pretty(&Versioned {
        version: if state.client_turns.is_empty() {
            BASE_STATE_VERSION
        } else {
            CLAIM_STATE_VERSION
        },
        state,
    })
}

/// Reads `state.json`, bringing a file from an older hotswap up to this build's format.
///
/// # Errors
///
/// Returns an error when the file is malformed or from a newer hotswap.
pub(crate) fn decode_state(bytes: &[u8]) -> Result<State, LoadError> {
    let Version { version } = from_json(STATE_FILE, bytes)?;
    if version > CLAIM_STATE_VERSION {
        return Err(LoadError::TooNew(version));
    }
    if version >= BASE_STATE_VERSION {
        return from_json(STATE_FILE, bytes);
    }
    let mut state: Value = from_json(STATE_FILE, bytes)?;
    migrate(&mut state, version);
    serde_json::from_value(state).map_err(|error| LoadError::Migration {
        from: version,
        reason: error.to_string(),
    })
}

/// Updates an older `state.json`, one version's change at a time.
fn migrate(state: &mut Value, from: u32) {
    if from < BASE_STATE_VERSION {
        signed_out_reasons_to_codes(state);
    }
}

/// Version 1 kept a signed-out reason as the words the list showed.
fn signed_out_reasons_to_codes(state: &mut Value) {
    let reasons = state
        .get_mut("accounts")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(|account| account.get_mut("logins")?.as_object_mut())
        .flat_map(|logins| logins.values_mut())
        .filter_map(|login| login.get_mut("signed_out")?.get_mut("reason"));
    for reason in reasons {
        let code = match reason.as_str() {
            Some("the service rejected it") => "rejected",
            Some("login expired") => "expired",
            Some("logged out") => "logged_out",
            // Version 1 wrote no other reason; one edited in by hand fails to load as it stands.
            _ => continue,
        };
        *reason = Value::from(code);
    }
}

/// The settings in the store, or the defaults when there is no file yet.
///
/// # Errors
///
/// Returns an error when the file can't be read, is malformed, or breaks a rule.
pub fn load_settings(store: &impl Store) -> Result<Settings, LoadError> {
    let bytes = store.load(StoreFile::Settings).map_err(|source| LoadError::Read {
        file: SETTINGS_FILE,
        source,
    })?;
    Ok(bytes
        .map(|bytes| decode_settings(&bytes))
        .transpose()?
        .unwrap_or_default())
}

/// Reads `settings.json` and checks its rules.
///
/// # Errors
///
/// Returns an error when the file is malformed or breaks a rule.
pub fn decode_settings(bytes: &[u8]) -> Result<Settings, LoadError> {
    let settings: Settings = from_json(SETTINGS_FILE, bytes)?;
    settings.validate()?;
    Ok(settings)
}

fn from_json<T: serde::de::DeserializeOwned>(file: &'static str, bytes: &[u8]) -> Result<T, LoadError> {
    serde_json::from_slice(bytes).map_err(|error| LoadError::Malformed {
        file,
        line: error.line(),
        column: error.column(),
    })
}

#[cfg(test)]
mod tests {
    use hotswap_core::model::{RenewalFailed, SignedOut, SignedOutReason};
    use hotswap_core::usage::resets::{Grant, Resets};
    use hotswap_core::usage::{Usage, UsageRead, UsageReport, Window};
    use jiff::SignedDuration;

    use super::*;

    fn now() -> Timestamp {
        "2026-11-07T12:00:00Z".parse().unwrap()
    }

    fn hours_ago(hours: i64) -> Timestamp {
        now() - SignedDuration::from_hours(hours)
    }

    fn key(name: &str) -> AccountKey {
        AccountKey::new(name, "org")
    }

    fn sample() -> State {
        let account = Account {
            key: key("work"),
            service: Service::Anthropic,
            name: AccountName::new("work").unwrap(),
            email: Some("w@x.com".into()),
        };
        let mut login = SavedLogin {
            meta: LoginMeta {
                expires_at: None,
                signed_out: Some(SignedOut {
                    at: now(),
                    reason: SignedOutReason::Expired,
                }),
                renewal_failed: Some(RenewalFailed {
                    at: now(),
                    reason: String::from("server error 503"),
                }),
            },
            usage: UsageCache::default(),
        };
        login.usage.record(
            UsageRead::Limits(UsageReport {
                usage: Usage {
                    five_hour: Some(Window {
                        used_percent: 12.0,
                        resets_at: Some(now()),
                    }),
                    weekly: None,
                },
                fable: None,
                plan: Some("pro".into()),
                resets: Some(Resets {
                    grants: vec![Grant {
                        id: "g1".into(),
                        service_type: Some("full".into()),
                        count: 2,
                        ends_at: Some(now()),
                        usable_now: Some(false),
                        unavailable_reason: Some("cooldown".into()),
                        ..Grant::default()
                    }],
                    usable_count: None,
                }),
                unlisted_resets: None,
            }),
            now(),
        );
        let mut state = State {
            accounts: vec![SavedAccount {
                account,
                logins: BTreeMap::from([(App::ClaudeCode, login)]),
            }],
            ..State::default()
        };
        state.app_mut(App::ClaudeCode).last_switch = Some(Switch {
            at: now(),
            to: key("work"),
        });
        state
    }

    #[test]
    fn state_reads_back_as_written() {
        let state = sample();
        assert_eq!(decode_state(&encode_state(&state).unwrap()).unwrap(), state);
    }

    #[test]
    fn state_json_carries_its_version() {
        let json: serde_json::Value = serde_json::from_slice(&encode_state(&State::default()).unwrap()).unwrap();
        assert_eq!(json["version"], BASE_STATE_VERSION);
    }

    #[test]
    fn older_daemons_cannot_silently_drop_an_outstanding_grant() {
        let mut state = sample();
        state.client_turns.insert(
            "thread".into(),
            ClientTurn {
                turn: "turn".into(),
                rollout: None,
                claim: "client".into(),
                at: now(),
                stage: ClientStage::Offered(key("work")),
            },
        );
        let bytes = encode_state(&state).unwrap();
        let Version { version } = serde_json::from_slice(&bytes).unwrap();
        assert!(version > BASE_STATE_VERSION);
        assert_eq!(decode_state(&bytes).unwrap(), state);
        state.client_turns.clear();
        let plain: Version = serde_json::from_slice(&encode_state(&state).unwrap()).unwrap();
        assert_eq!(plain.version, BASE_STATE_VERSION);
    }

    #[test]
    fn state_from_a_newer_hotswap_is_refused() {
        let newer = CLAIM_STATE_VERSION + 1;
        let error = decode_state(format!(r#"{{"version": {newer}}}"#).as_bytes()).unwrap_err();
        assert!(matches!(error, LoadError::TooNew(version) if version == newer));
        assert!(error.to_string().contains("newer hotswap"));
    }

    /// A version 1 `state.json` with one account whose logins are marked with each of `reasons`.
    fn version_1(reasons: &[(&str, &str)]) -> Vec<u8> {
        let logins: serde_json::Map<String, Value> = reasons
            .iter()
            .map(|(app, reason)| {
                let login = serde_json::json!({
                    "expires_at": null,
                    "signed_out": {"at": "2026-11-07T12:00:00Z", "reason": reason},
                });
                ((*app).to_owned(), login)
            })
            .collect();
        serde_json::json!({
            "version": 1,
            "accounts": [{
                "key": "work/org",
                "service": "anthropic",
                "name": "work",
                "email": null,
                "logins": logins,
            }],
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn version_1_signed_out_reasons_become_codes() {
        let state = decode_state(&version_1(&[
            ("claude-code", "the service rejected it"),
            ("claude-desktop", "login expired"),
        ]))
        .unwrap();
        let reason = |app| state.accounts[0].logins[&app].meta.signed_out.as_ref().unwrap().reason;
        assert_eq!(reason(App::ClaudeCode), SignedOutReason::Rejected);
        assert_eq!(reason(App::ClaudeDesktop), SignedOutReason::Expired);

        let codex = r#"{"version": 1, "accounts": [{"key": "u/w", "service": "openai", "name": "work",
            "email": null, "logins": {"codex": {"expires_at": null,
            "signed_out": {"at": "2026-11-07T12:00:00Z", "reason": "logged out"}}}}]}"#;
        let state = decode_state(codex.as_bytes()).unwrap();
        let mark = state.accounts[0].logins[&App::Codex].meta.signed_out.as_ref().unwrap();
        assert_eq!(mark.reason, SignedOutReason::LoggedOut);
    }

    #[test]
    fn migrated_state_is_written_back_in_this_builds_format() {
        let state = decode_state(&version_1(&[("claude-code", "login expired")])).unwrap();
        let json: Value = serde_json::from_slice(&encode_state(&state).unwrap()).unwrap();
        assert_eq!(json["version"], BASE_STATE_VERSION);
        assert_eq!(
            json["accounts"][0]["logins"]["claude-code"]["signed_out"]["reason"],
            "expired"
        );
    }

    #[test]
    fn a_version_1_reason_hotswap_never_wrote_fails_to_load() {
        let error = decode_state(&version_1(&[("claude-code", "who knows")])).unwrap_err();
        assert!(matches!(error, LoadError::Migration { from: 1, .. }), "{error}");
        assert!(error.to_string().contains("version 1"), "{error}");
    }

    #[test]
    fn version_1_without_signed_out_marks_loads_as_it_was() {
        let state = decode_state(br#"{"version": 1, "continued_threads": {"t1": "2026-11-07T12:00:00Z"}}"#).unwrap();
        assert_eq!(state.continued_threads.keys().collect::<Vec<_>>(), ["t1"]);
    }

    #[test]
    fn session_and_thread_ids_load_and_save_in_the_same_shape() {
        let json = serde_json::json!({
            "version": BASE_STATE_VERSION,
            "failures": {"s1": [{"account": "work/org", "at": "2026-11-07T11:00:00Z"}]},
            "last_wakes": {"s1": "2026-11-07T11:30:00Z"},
            "left_wakes": {"s2": {
                "left_at": "2026-11-07T11:40:00Z",
                "headless": [{"session_id": "h1", "cwd": "/w", "at": "2026-11-07T11:41:00Z"}],
            }},
            "continued_threads": {"t1": "2026-11-07T11:50:00Z"},
            "handled_markers": {"t1": {"id": "n1", "at": "2026-11-07T11:45:00Z"}},
        });
        let state = decode_state(json.to_string().as_bytes()).unwrap();
        assert_eq!(state.left_wakes["s2"].headless[0].session_id, "h1");
        assert!(state.continued_threads.contains_key("t1"));

        let saved: Value = serde_json::from_slice(&encode_state(&state).unwrap()).unwrap();
        for field in [
            "failures",
            "last_wakes",
            "left_wakes",
            "continued_threads",
            "handled_markers",
        ] {
            assert_eq!(saved[field], json[field], "{field}");
        }
    }

    #[test]
    fn state_without_a_version_is_malformed() {
        assert!(matches!(decode_state(b"{}"), Err(LoadError::Malformed { .. })));
    }

    #[test]
    fn settings_that_break_a_rule_are_refused() {
        let error = decode_settings(br#"{"debug": {"early_switch": 10}}"#).unwrap_err();
        assert!(matches!(error, LoadError::Settings(SettingsError::EarlySwitch(10))));
    }

    #[test]
    fn expiring_drops_only_records_past_their_lifetime() {
        let identity = |at| CachedIdentity {
            identity: Identity {
                key: key("work"),
                email: None,
                display_name: None,
            },
            at,
        };
        let failure = |at| Failure { account: None, at };
        let mut state = State {
            identities: BTreeMap::from([
                ("old".into(), identity(hours_ago(48))),
                ("new".into(), identity(hours_ago(47))),
            ]),
            failures: BTreeMap::from([
                ("gone".into(), vec![failure(hours_ago(1))]),
                ("kept".into(), vec![failure(hours_ago(1)), failure(now())]),
            ]),
            handled_notes: BTreeMap::from([(note("old"), hours_ago(24)), (note("new"), hours_ago(23))]),
            left_wakes: BTreeMap::from([
                (
                    "old".into(),
                    LeftWake {
                        left_at: hours_ago(1),
                        headless: vec![],
                    },
                ),
                (
                    "new".into(),
                    LeftWake {
                        left_at: now(),
                        headless: vec![headless("old", hours_ago(1)), headless("new", now())],
                    },
                ),
            ]),
            last_wakes: BTreeMap::from([
                ("old".into(), now() - SignedDuration::from_secs(30)),
                ("new".into(), now() - SignedDuration::from_secs(29)),
            ]),
            continued_threads: BTreeMap::from([("old".into(), hours_ago(24)), ("new".into(), hours_ago(23))]),
            handled_markers: BTreeMap::from([
                (
                    "old".into(),
                    HandledMarker {
                        id: note("m1"),
                        at: hours_ago(24),
                        rollout: None,
                        ran_again: false,
                        subagent: false,
                    },
                ),
                (
                    "new".into(),
                    HandledMarker {
                        id: note("m2"),
                        at: hours_ago(23),
                        rollout: Some(PathBuf::from("/c/sessions/rollout-m2.jsonl")),
                        ran_again: true,
                        subagent: false,
                    },
                ),
            ]),
            ..State::default()
        };
        state.expire(now());
        assert_eq!(state.identities.keys().collect::<Vec<_>>(), ["new"]);
        assert_eq!(state.failures.keys().collect::<Vec<_>>(), ["kept"]);
        assert_eq!(state.failures["kept"].len(), 1);
        assert_eq!(state.handled_notes.keys().collect::<Vec<_>>(), [&note("new")]);
        assert_eq!(state.left_wakes.keys().collect::<Vec<_>>(), ["new"]);
        assert_eq!(state.left_wakes["new"].headless, [headless("new", now())]);
        assert_eq!(state.last_wakes.keys().collect::<Vec<_>>(), ["new"]);
        assert_eq!(state.continued_threads.keys().collect::<Vec<_>>(), ["new"]);
        assert_eq!(state.handled_markers.keys().collect::<Vec<_>>(), ["new"]);
    }

    fn headless(session_id: &str, at: Timestamp) -> HeadlessStop {
        HeadlessStop {
            session_id: session_id.into(),
            cwd: None,
            at,
        }
    }

    fn note(id: &str) -> NoteId {
        serde_json::from_value(serde_json::Value::String(id.into())).unwrap()
    }

    #[test]
    fn logins_follow_saved_order_and_service() {
        let mut state = sample();
        let mut second = state.accounts[0].clone();
        second.account.key = key("personal");
        second.account.name = AccountName::new("personal").unwrap();
        state.accounts.insert(0, second);
        let names: Vec<&str> = state
            .logins(App::ClaudeCode)
            .map(|(saved, _)| saved.account.name.as_str())
            .collect();
        assert_eq!(names, ["personal", "work"]);
        assert_eq!(state.logins(App::Codex).count(), 0);
    }
}
