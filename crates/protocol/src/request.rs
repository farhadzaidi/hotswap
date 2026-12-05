//! What a client asks for. A connection carries one request, sent after the client's hello.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::{App, ResetKind};
use crate::remote::{HostSession, SessionSelector};
use crate::session::{SessionRef, TurnEnded};
use crate::settings::{AutoSwapSetting, EarlySwitch};

/// One request. A field that is optional may be left out, which means the same as `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type")]
pub enum Request {
    /// Accounts and usage, as a snapshot.
    #[serde(rename = "accounts.list")]
    AccountsList {
        /// Only these apps; `null` means every app.
        #[serde(default)]
        apps: Option<Vec<App>>,
        /// Read usage from the services first. Only when a person asks: the services rate-limit each login.
        #[serde(default)]
        refresh: bool,
        #[serde(default)]
        environment: Option<Environment>,
    },
    /// Switches an app to an account.
    #[serde(rename = "accounts.use")]
    AccountsUse {
        app: App,
        #[serde(flatten)]
        account: AccountRef,
        #[serde(default)]
        environment: Option<Environment>,
    },
    /// Switches an app to the account with the most room.
    #[serde(rename = "accounts.next")]
    AccountsNext {
        app: App,
        #[serde(default)]
        environment: Option<Environment>,
    },
    /// Marks or unmarks a reserve account, chosen only when every other account is out.
    #[serde(rename = "accounts.set_reserve")]
    AccountsSetReserve {
        app: App,
        #[serde(flatten)]
        account: AccountRef,
        on: bool,
        #[serde(default)]
        environment: Option<Environment>,
    },
    /// Renames an account in every app of its service.
    #[serde(rename = "accounts.rename")]
    AccountsRename {
        app: App,
        #[serde(flatten)]
        account: AccountRef,
        new_name: String,
        #[serde(default)]
        environment: Option<Environment>,
    },
    /// Forgets an app's saved login.
    #[serde(rename = "accounts.remove")]
    AccountsRemove {
        app: App,
        #[serde(flatten)]
        account: AccountRef,
        #[serde(default)]
        environment: Option<Environment>,
    },
    /// Spends one of an account's banked resets: one of `kind`, or the one `reset_id` names. With neither,
    /// it spends a full reset; a reset of another kind is spent only when named.
    #[serde(rename = "accounts.reset")]
    AccountsReset {
        /// `claude-code` or `codex`; `null` lets the daemon find the app the account is saved for.
        #[serde(default)]
        app: Option<App>,
        #[serde(flatten)]
        account: AccountRef,
        /// The kind to spend: the usable reset of that kind that expires first. Not with `reset_id`.
        #[serde(default)]
        kind: Option<ResetKind>,
        /// The reset's id, from the account's `items`. Not with `kind`.
        #[serde(default)]
        reset_id: Option<String>,
        #[serde(default)]
        environment: Option<Environment>,
    },
    /// Finds saved `claude-code` logins filed under the wrong account. It calls the service once per login.
    #[serde(rename = "accounts.verify")]
    AccountsVerify,
    #[serde(rename = "settings.get")]
    SettingsGet,
    /// Sets the auto-swap default when `app` is `null`, or else one app's setting.
    #[serde(rename = "settings.set_auto_swap")]
    SettingsSetAutoSwap {
        #[serde(default)]
        app: Option<App>,
        value: AutoSwapSetting,
    },
    /// Changes the debug settings it is given; `null` leaves a setting alone.
    #[serde(rename = "settings.set_debug")]
    SettingsSetDebug {
        #[serde(default)]
        log: Option<bool>,
        #[serde(default)]
        early_switch: Option<EarlySwitch>,
    },
    #[serde(rename = "session.turn_ended")]
    SessionTurnEnded(TurnEnded),
    /// Holds a session the client runs itself, until the client closes the connection. The daemon never
    /// continues a held session on its own; the client's own turn ends still get their verdicts.
    #[serde(rename = "session.hold")]
    SessionHold {
        /// `claude-code` or `codex`.
        app: App,
        session: SessionRef,
    },
    /// Starts signing in to another account, after saving the app's current login.
    #[serde(rename = "sign_in.begin")]
    SignInBegin {
        app: App,
        #[serde(default)]
        environment: Option<Environment>,
    },
    /// Saves the account the sign-in just signed in to.
    #[serde(rename = "sign_in.finish")]
    SignInFinish { sign_in: String },
    #[serde(rename = "sign_in.cancel")]
    SignInCancel { sign_in: String },
    /// Follows changes as they happen: a snapshot, then events until the connection closes.
    #[serde(rename = "events.subscribe")]
    EventsSubscribe {
        /// Only these apps' entries and events; `null` means every app.
        #[serde(default)]
        apps: Option<Vec<App>>,
        #[serde(default)]
        environment: Option<Environment>,
    },
    /// Remote as it stands: whether it runs, the orchestrator, and the remote and local sessions.
    #[serde(rename = "remote.status")]
    RemoteStatus,
    /// Sets remote up on a saved account, or changes the orchestrator's folder, mode, or title. `null`
    /// keeps a choice.
    #[serde(rename = "remote.setup")]
    RemoteSetup {
        /// The saved `claude-code` account to sign the remote config in to, by name.
        #[serde(default)]
        account: Option<String>,
        #[serde(default)]
        folder: Option<String>,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        title: Option<String>,
        /// The folder the client runs in, which the orchestrator works in the first time.
        #[serde(default)]
        cwd: Option<String>,
        /// The person confirmed an account that isn't a reserve account.
        #[serde(default)]
        confirm_unreserved: bool,
        /// The client ran the sign-in step, whatever became of it.
        #[serde(default)]
        after_sign_in: bool,
    },
    /// Makes local sessions remote, and tells a host how to make its own remote.
    #[serde(rename = "remote.on")]
    RemoteOn {
        /// `null` names none of the running sessions, only `host_sessions`.
        #[serde(default)]
        sessions: Option<SessionSelector>,
        #[serde(default)]
        host_sessions: Vec<HostSession>,
    },
    /// Makes remote sessions local, and tells a host how to make its own local; with `stop`, then stops the
    /// orchestrator.
    #[serde(rename = "remote.off")]
    RemoteOff {
        #[serde(default)]
        sessions: Option<SessionSelector>,
        #[serde(default)]
        host_sessions: Vec<HostSession>,
        #[serde(default)]
        stop: bool,
        /// The client's own process ID, to tell whether it runs inside the orchestrator.
        #[serde(default)]
        caller_pid: Option<u32>,
    },
    /// Starts a new remote session in a folder.
    #[serde(rename = "remote.new")]
    RemoteNew {
        folder: String,
        #[serde(default)]
        title: Option<String>,
    },
    /// Undoes setup.
    #[serde(rename = "remote.remove")]
    RemoteRemove {
        #[serde(default)]
        caller_pid: Option<u32>,
    },
    /// The command that shows a background session in a terminal: one named, or the one queued for a
    /// terminal.
    #[serde(rename = "remote.attach")]
    RemoteAttach {
        #[serde(default)]
        session: Option<String>,
        /// A terminal key, from the shell hook.
        #[serde(default)]
        queued: Option<String>,
    },
    /// Stops the daemon once it has answered.
    #[serde(rename = "daemon.shutdown")]
    DaemonShutdown,
}

impl Request {
    /// Every request kind, in the order the API reference lists them.
    pub const KINDS: [&'static str; 25] = [
        "accounts.list",
        "accounts.use",
        "accounts.next",
        "accounts.set_reserve",
        "accounts.rename",
        "accounts.remove",
        "accounts.reset",
        "accounts.verify",
        "settings.get",
        "settings.set_auto_swap",
        "settings.set_debug",
        "session.turn_ended",
        "session.hold",
        "sign_in.begin",
        "sign_in.finish",
        "sign_in.cancel",
        "events.subscribe",
        "remote.status",
        "remote.setup",
        "remote.on",
        "remote.off",
        "remote.new",
        "remote.remove",
        "remote.attach",
        "daemon.shutdown",
    ];

    /// The optional request fields added after their request kind, as `<request kind>.<field>`.
    pub const FIELDS: [&'static str; 2] = [Self::TURN_ENDED_REMOTE, Self::RESET_KIND];

    /// A turn end's `remote`.
    const TURN_ENDED_REMOTE: &'static str = "session.turn_ended.remote";
    /// A reset's `kind`.
    const RESET_KIND: &'static str = "accounts.reset.kind";

    /// The capabilities a daemon needs to carry the request out as sent: its kind, and each field added later
    /// that it sets. A daemon without a field's capability would ignore the field.
    pub fn needs(&self) -> Vec<&'static str> {
        let mut needs = vec![self.kind()];
        match self {
            Request::SessionTurnEnded(TurnEnded { remote: true, .. }) => needs.push(Self::TURN_ENDED_REMOTE),
            Request::AccountsReset { kind: Some(_), .. } => needs.push(Self::RESET_KIND),
            _ => {}
        }
        needs
    }

    /// The request's kind, as its `type` names it and the daemon's capabilities list it.
    pub const fn kind(&self) -> &'static str {
        match self {
            Request::AccountsList { .. } => "accounts.list",
            Request::AccountsUse { .. } => "accounts.use",
            Request::AccountsNext { .. } => "accounts.next",
            Request::AccountsSetReserve { .. } => "accounts.set_reserve",
            Request::AccountsRename { .. } => "accounts.rename",
            Request::AccountsRemove { .. } => "accounts.remove",
            Request::AccountsReset { .. } => "accounts.reset",
            Request::AccountsVerify => "accounts.verify",
            Request::SettingsGet => "settings.get",
            Request::SettingsSetAutoSwap { .. } => "settings.set_auto_swap",
            Request::SettingsSetDebug { .. } => "settings.set_debug",
            Request::SessionTurnEnded(_) => "session.turn_ended",
            Request::SessionHold { .. } => "session.hold",
            Request::SignInBegin { .. } => "sign_in.begin",
            Request::SignInFinish { .. } => "sign_in.finish",
            Request::SignInCancel { .. } => "sign_in.cancel",
            Request::EventsSubscribe { .. } => "events.subscribe",
            Request::RemoteStatus => "remote.status",
            Request::RemoteSetup { .. } => "remote.setup",
            Request::RemoteOn { .. } => "remote.on",
            Request::RemoteOff { .. } => "remote.off",
            Request::RemoteNew { .. } => "remote.new",
            Request::RemoteRemove { .. } => "remote.remove",
            Request::RemoteAttach { .. } => "remote.attach",
            Request::DaemonShutdown => "daemon.shutdown",
        }
    }
}

/// An account named by its key or by its name, written as the fields `key` and `name`, exactly one of
/// them set. A key is safer: a rename between two requests changes the name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "AccountRefFields", into = "AccountRefFields")]
pub enum AccountRef {
    Key(String),
    Name(String),
}

/// How [`AccountRef`] is written: both fields, one of them `null`.
#[derive(Serialize, Deserialize, JsonSchema)]
struct AccountRefFields {
    /// The account key. Set exactly one of `key` and `name`.
    #[serde(default)]
    key: Option<String>,
    /// The account's name. Set exactly one of `key` and `name`.
    #[serde(default)]
    name: Option<String>,
}

impl TryFrom<AccountRefFields> for AccountRef {
    type Error = &'static str;

    fn try_from(fields: AccountRefFields) -> Result<Self, Self::Error> {
        match (fields.key, fields.name) {
            (Some(key), None) => Ok(AccountRef::Key(key)),
            (None, Some(name)) => Ok(AccountRef::Name(name)),
            (Some(_), Some(_)) => Err("name the account by key or by name, not both"),
            (None, None) => Err("name the account by key or by name"),
        }
    }
}

impl From<AccountRef> for AccountRefFields {
    fn from(account: AccountRef) -> Self {
        match account {
            AccountRef::Key(key) => Self {
                key: Some(key),
                name: None,
            },
            AccountRef::Name(name) => Self {
                key: None,
                name: Some(name),
            },
        }
    }
}

/// The names of the variables that are set, and not empty, where the client runs the apps. Claude Code
/// bypasses the saved login when some of them are set; the daemon can't see the client's environment, so
/// it judges by these names. Values are never sent: some are secrets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Environment {
    pub set_variables: Vec<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn request(value: Value) -> Request {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn an_account_is_named_by_key_or_by_name() {
        let by_key = request(json!({"type": "accounts.remove", "app": "codex", "key": "user-1/org-1", "name": null}));
        assert!(
            matches!(by_key, Request::AccountsRemove { account: AccountRef::Key(key), .. } if key == "user-1/org-1")
        );
        let by_name = request(json!({"type": "accounts.remove", "app": "codex", "name": "old"}));
        assert!(matches!(by_name, Request::AccountsRemove { account: AccountRef::Name(name), .. } if name == "old"));
    }

    #[test]
    fn an_account_named_both_ways_or_neither_is_refused() {
        for fields in [
            json!({"key": "user-1/org-1", "name": "old"}),
            json!({"key": null, "name": null}),
            json!({}),
        ] {
            let mut value = json!({"type": "accounts.remove", "app": "codex"});
            value
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            assert!(serde_json::from_value::<Request>(value).is_err());
        }
    }

    #[test]
    fn an_account_reference_writes_both_fields() {
        let rename = Request::AccountsRename {
            app: App::ClaudeCode,
            account: AccountRef::Name("work".into()),
            new_name: "office".into(),
            environment: None,
        };
        assert_eq!(
            serde_json::to_value(&rename).unwrap(),
            json!({"type": "accounts.rename", "app": "claude-code", "key": null, "name": "work", "new_name": "office", "environment": null})
        );
    }

    #[test]
    fn optional_fields_may_be_left_out() {
        assert_eq!(
            request(json!({"type": "accounts.list"})),
            Request::AccountsList {
                apps: None,
                refresh: false,
                environment: None,
            }
        );
        assert_eq!(
            request(json!({"type": "settings.set_auto_swap", "value": "on"})),
            Request::SettingsSetAutoSwap {
                app: None,
                value: AutoSwapSetting::On,
            }
        );
    }

    #[test]
    fn unknown_fields_are_ignored() {
        assert_eq!(
            request(json!({"type": "accounts.next", "app": "codex", "since_v2": true})),
            Request::AccountsNext {
                app: App::Codex,
                environment: None,
            }
        );
        assert_eq!(
            request(json!({"type": "settings.get", "since_v2": true})),
            Request::SettingsGet
        );
        assert_eq!(
            request(json!({"type": "accounts.use", "app": "codex", "name": "work", "since_v2": 1})),
            Request::AccountsUse {
                app: App::Codex,
                account: AccountRef::Name("work".into()),
                environment: None,
            }
        );
    }

    #[test]
    fn a_request_needs_its_kind_and_each_later_field_it_sets() {
        let reset = |kind| Request::AccountsReset {
            app: None,
            account: AccountRef::Name("work".into()),
            kind,
            reset_id: None,
            environment: None,
        };
        assert_eq!(reset(None).needs(), ["accounts.reset"]);
        assert_eq!(
            reset(Some(ResetKind::Full)).needs(),
            ["accounts.reset", "accounts.reset.kind"]
        );
        assert_eq!(Request::SettingsGet.needs(), ["settings.get"]);
        for field in Request::FIELDS {
            assert!(
                Request::KINDS.iter().any(|kind| field.starts_with(&format!("{kind}."))),
                "{field}"
            );
        }
    }

    #[test]
    fn an_unknown_request_kind_does_not_parse() {
        assert!(serde_json::from_value::<Request>(json!({"type": "accounts.merge"})).is_err());
    }
}
