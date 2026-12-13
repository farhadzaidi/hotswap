//! Apps, services, accounts, and their names, and the IDs the apps give their sessions and threads.

use std::borrow::Borrow;
use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::paths;

/// A program whose login hotswap manages. The order of the variants is the order hotswap shows them in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum App {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
}

impl App {
    /// Every app, in display order.
    pub const ALL: [App; 3] = [App::ClaudeCode, App::ClaudeDesktop, App::Codex];

    /// The name commands and files use for the app.
    pub const fn as_str(self) -> &'static str {
        match self {
            App::ClaudeCode => "claude-code",
            App::ClaudeDesktop => "claude-desktop",
            App::Codex => "codex",
        }
    }

    /// The company that issues the app's accounts.
    pub const fn service(self) -> Service {
        match self {
            App::ClaudeCode | App::ClaudeDesktop => Service::Anthropic,
            App::Codex => Service::OpenAi,
        }
    }

    /// The other Claude app, which signs in to the same accounts; Codex has none.
    pub const fn other_claude_app(self) -> Option<App> {
        match self {
            App::ClaudeCode => Some(App::ClaudeDesktop),
            App::ClaudeDesktop => Some(App::ClaudeCode),
            App::Codex => None,
        }
    }

    /// Whether the app can switch on its own at a usage limit. The desktop app has no hook to do it from.
    pub const fn auto_swaps(self) -> bool {
        !matches!(self, App::ClaudeDesktop)
    }

    /// Whether the daemon watches the app's login files. The desktop app rewrites its files constantly,
    /// and they lag behind its memory while it runs, so its logins are saved by commands instead.
    pub const fn login_is_watched(self) -> bool {
        !matches!(self, App::ClaudeDesktop)
    }

    /// Whether the app spends an account's banked resets. The desktop app's resets belong to the account,
    /// which Claude Code spends.
    pub const fn spends_resets(self) -> bool {
        !matches!(self, App::ClaudeDesktop)
    }

    /// The command a person runs the app with; the desktop app has none. An app with a command is installed
    /// only where its command is found.
    pub const fn command(self) -> Option<&'static str> {
        match self {
            App::ClaudeCode => Some(paths::CLAUDE_PROGRAM),
            App::ClaudeDesktop => None,
            App::Codex => Some(paths::CODEX_PROGRAM),
        }
    }
}

impl fmt::Display for App {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for App {
    type Err = UnknownApp;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        App::ALL
            .into_iter()
            .find(|app| app.as_str() == s)
            .ok_or_else(|| UnknownApp(s.to_owned()))
    }
}

/// A word that names no app.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown app {0}; the apps are claude-code, claude-desktop, and codex")]
pub struct UnknownApp(pub String);

/// The company that issues an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Anthropic,
    OpenAi,
}

impl Service {
    /// The company's name, as messages say it.
    pub const fn name(self) -> &'static str {
        match self {
            Service::Anthropic => "Anthropic",
            Service::OpenAi => "OpenAI",
        }
    }

    /// The name files use for the service.
    const fn as_str(self) -> &'static str {
        match self {
            Service::Anthropic => "anthropic",
            Service::OpenAi => "openai",
        }
    }
}

impl fmt::Display for Service {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Service {
    type Err = UnknownService;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Service::Anthropic, Service::OpenAi]
            .into_iter()
            .find(|service| service.as_str() == s)
            .ok_or_else(|| UnknownService(s.to_owned()))
    }
}

/// A word that names no service.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown service {0}; the services are anthropic and openai")]
pub struct UnknownService(pub String);

/// Identifies one account at its service. Names are only labels; everything hotswap keeps is keyed by this.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountKey(String);

impl AccountKey {
    /// Joins the account's ID with its organization's ID (Anthropic) or its workspace's ID (OpenAI). A person
    /// in two organizations has two accounts.
    pub fn new(account: &str, organization: &str) -> Self {
        Self(format!("{account}/{organization}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The organization's ID (Anthropic) or the workspace's ID (OpenAI), when the key has one.
    pub fn organization(&self) -> Option<&str> {
        self.0.split_once('/').map(|(_, organization)| organization)
    }
}

/// A key as hotswap wrote it, such as one a client sends back.
impl From<String> for AccountKey {
    fn from(key: String) -> Self {
        Self(key)
    }
}

impl fmt::Display for AccountKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The label commands use for an account: letters, digits, `.`, `_`, and `-`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AccountName(String);

impl AccountName {
    /// Checks that `name` is a valid account name.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidName`] when the name is empty or has any other character.
    pub fn new(name: impl Into<String>) -> Result<Self, InvalidName> {
        let name = name.into();
        if name.is_empty() {
            Err(InvalidName::Empty)
        } else if name.chars().all(is_name_char) {
            Ok(Self(name))
        } else {
            Err(InvalidName::Characters(name))
        }
    }

    /// Wraps a name the caller built only from valid characters.
    pub(crate) fn from_valid(name: String) -> Self {
        debug_assert!(!name.is_empty() && name.chars().all(is_name_char));
        Self(name)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether hotswap keeps the name for a command of its own: `hotswap reset list` would be ambiguous with
    /// an account named `list`. A name saved before it was reserved still loads.
    pub fn is_reserved(&self) -> bool {
        RESERVED_NAMES.contains(&self.0.as_str())
    }
}

/// The names no new account gets and no rename gives.
const RESERVED_NAMES: [&str; 1] = ["list"];

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

impl fmt::Display for AccountName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for AccountName {
    type Err = InvalidName;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl TryFrom<String> for AccountName {
    type Error = InvalidName;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::new(name)
    }
}

impl From<AccountName> for String {
    fn from(name: AccountName) -> Self {
        name.0
    }
}

/// Why a name was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidName {
    #[error("a name can't be empty")]
    Empty,
    #[error("{0} isn't a valid account name: use only letters, digits, '.', '_', and '-'")]
    Characters(String),
}

/// An ID an app hands out, kept as the app gave it. It is written as the bare string, so the files that
/// hold one keep their shape, and it reads as a `str` where a map is keyed by it.
macro_rules! app_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $name {
            fn from(id: String) -> Self {
                Self(id)
            }
        }

        impl From<&str> for $name {
            fn from(id: &str) -> Self {
                Self(id.to_owned())
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.0 == *other
            }
        }
    };
}

app_id!(
    /// A Claude Code or Codex session, as its hook and its files name it. A Codex session's ID is its
    /// thread's.
    SessionId
);

app_id!(
    /// A Codex thread, as its rollout file and `codex` name it.
    ThreadId
);

/// A Codex session and its thread share one ID.
impl From<SessionId> for ThreadId {
    fn from(session: SessionId) -> Self {
        Self(session.0)
    }
}

impl From<ThreadId> for SessionId {
    fn from(thread: ThreadId) -> Self {
        Self(thread.0)
    }
}

/// One identity at a service, with its label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub key: AccountKey,
    pub service: Service,
    pub name: AccountName,
    pub email: Option<String>,
}

/// What hotswap knows about one app's saved login, apart from its secrets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginMeta {
    /// When the refresh token expires, when the app reports it.
    pub expires_at: Option<Timestamp>,
    /// Set when the service stopped accepting the login.
    pub signed_out: Option<SignedOut>,
    /// Set when the last renewal before the login expires failed for a reason that may pass; cleared when a
    /// renewal works or the login is saved again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewal_failed: Option<RenewalFailed>,
}

/// A renewal before expiry that failed, and why, for `doctor`. The reason holds no secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenewalFailed {
    pub at: Timestamp,
    pub reason: String,
}

/// A mark that a saved login no longer works.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedOut {
    pub at: Timestamp,
    pub reason: SignedOutReason,
}

/// Why a saved login was marked signed out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignedOutReason {
    /// The service rejected a usage read with it.
    Rejected,
    /// Its renewal was refused.
    Expired,
    /// The app's login was removed, which only logging out does.
    LoggedOut,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_key_names_its_organization() {
        assert_eq!(AccountKey::new("user-1", "org-1").organization(), Some("org-1"));
        assert_eq!(AccountKey::from(String::from("odd")).organization(), None);
    }

    #[test]
    fn apps_parse_from_their_names_and_back() {
        for app in App::ALL {
            assert_eq!(app.as_str().parse::<App>(), Ok(app));
            assert_eq!(app.to_string(), app.as_str());
        }
    }

    #[test]
    fn an_unknown_app_name_is_refused_with_the_list_of_apps() {
        let err = "claude".parse::<App>().unwrap_err();
        assert_eq!(
            err.to_string(),
            "unknown app claude; the apps are claude-code, claude-desktop, and codex"
        );
    }

    #[test]
    fn apps_are_ordered_code_desktop_codex() {
        let mut apps = vec![App::Codex, App::ClaudeCode, App::ClaudeDesktop];
        apps.sort();
        assert_eq!(apps, App::ALL);
    }

    #[test]
    fn claude_apps_belong_to_anthropic_and_codex_to_openai() {
        assert_eq!(App::ClaudeCode.service(), Service::Anthropic);
        assert_eq!(App::ClaudeDesktop.service(), Service::Anthropic);
        assert_eq!(App::Codex.service(), Service::OpenAi);
    }

    #[test]
    fn only_the_desktop_app_cannot_auto_swap() {
        assert!(App::ClaudeCode.auto_swaps());
        assert!(!App::ClaudeDesktop.auto_swaps());
        assert!(App::Codex.auto_swaps());
    }

    #[test]
    fn only_the_desktop_app_login_is_not_watched() {
        assert!(App::ClaudeCode.login_is_watched());
        assert!(!App::ClaudeDesktop.login_is_watched());
        assert!(App::Codex.login_is_watched());
    }

    #[test]
    fn services_parse_from_their_names_and_back() {
        for service in [Service::Anthropic, Service::OpenAi] {
            assert_eq!(service.as_str().parse::<Service>(), Ok(service));
        }
        assert!("google".parse::<Service>().is_err());
    }

    #[test]
    fn apps_serialize_as_their_command_names() {
        assert_eq!(
            serde_json::to_string(&App::ClaudeDesktop).unwrap(),
            "\"claude-desktop\""
        );
        assert_eq!(serde_json::to_string(&Service::OpenAi).unwrap(), "\"openai\"");
    }

    #[test]
    fn an_account_key_differs_per_organization() {
        assert_ne!(AccountKey::new("user", "org-a"), AccountKey::new("user", "org-b"));
        assert_eq!(AccountKey::new("user", "org-a").as_str(), "user/org-a");
    }

    #[test]
    fn names_may_use_letters_digits_dots_underscores_and_dashes() {
        assert!(AccountName::new("Work.2_main-x").is_ok());
    }

    #[test]
    fn names_with_other_characters_are_refused() {
        for bad in ["my work", "work!", "wörk", "a/b"] {
            assert_eq!(AccountName::new(bad), Err(InvalidName::Characters(bad.to_owned())));
        }
    }

    #[test]
    fn an_empty_name_is_refused() {
        assert_eq!(AccountName::new(""), Err(InvalidName::Empty));
    }

    #[test]
    fn signed_out_reasons_are_stored_as_codes() {
        for (reason, code) in [
            (SignedOutReason::Rejected, "\"rejected\""),
            (SignedOutReason::Expired, "\"expired\""),
            (SignedOutReason::LoggedOut, "\"logged_out\""),
        ] {
            assert_eq!(serde_json::to_string(&reason).unwrap(), code);
            assert_eq!(serde_json::from_str::<SignedOutReason>(code).unwrap(), reason);
        }
    }

    #[test]
    fn list_is_reserved_and_a_name_saved_as_list_before_still_loads() {
        let saved = serde_json::from_str::<AccountName>("\"list\"").unwrap();
        assert!(saved.is_reserved());
        assert!(!AccountName::new("lists").unwrap().is_reserved());
    }

    #[test]
    fn an_invalid_name_in_a_file_fails_to_load() {
        assert!(serde_json::from_str::<AccountName>("\"bad name\"").is_err());
        assert_eq!(
            serde_json::from_str::<AccountName>("\"work\"").unwrap().as_str(),
            "work"
        );
    }
}
