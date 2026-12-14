//! Each app's login as a typed value, built from the parts the vault and the app's login slot hold.
//!
//! The parts are hotswap's own format. Login slots translate between them and the apps' files:
//!
//! | App | Part | Holds |
//! | --- | --- | --- |
//! | `claude-code` | `oauth` | `claudeAiOauth` from the credential store, as JSON |
//! | | `account` | `oauthAccount` from `~/.claude.json`, as JSON, when present |
//! | | `enrollment` | the Remote Control device enrollment keys, as a JSON object, when present |
//! | `claude-desktop` | `oauth` | the decrypted `oauth:` entries, as a JSON object from each token's cache key to `{token, expiresAt, scopes}` |
//! | | `oauth_entries` | the `oauth:` entries of `config.json` as the app stored them, encrypted, as a JSON object. Tokens are read from `oauth`; restoring the login writes these back, in the app's own format |
//! | | `cookies` | the `Cookies` database |
//! | `codex` | `auth` | the text of `auth.json` |
//!
//! Times in the JSON parts are milliseconds since the epoch, as the apps store them.

use hotswap_core::login::{self as rules, DesktopToken, Identity};
use hotswap_core::model::{AccountKey, App};
use hotswap_core::secret::Secret;
use jiff::Timestamp;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use thiserror::Error;

use crate::ports::{LoginParts, RenewedTokens};

/// The names of the parts.
pub mod part {
    pub const OAUTH: &str = "oauth";
    pub const ACCOUNT: &str = "account";
    pub const ENROLLMENT: &str = "enrollment";
    pub const COOKIES: &str = "cookies";
    /// The desktop app's `oauth:` entries exactly as the app stored them. Restoring them verbatim keeps
    /// every entry the app uses, in its own format; `OAUTH` holds them decrypted, for reading tokens.
    pub const OAUTH_ENTRIES: &str = "oauth_entries";
    pub const AUTH: &str = "auth";
}

/// The key in Claude Code's `oauth` part that holds when its access token expires.
const EXPIRES_AT: &str = "expiresAt";

/// The key in Claude Code's `oauth` part that holds when its refresh token expires.
const REFRESH_EXPIRES_AT: &str = "refreshTokenExpiresAt";

/// The key in Claude Code's `account` part that names the account's organization.
const ORGANIZATION_NAME: &str = "organizationName";

/// Why parts don't make a login. Messages never quote the parts, which hold secrets.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum LoginError {
    /// The app holds a file but no tokens in it, as after logging out.
    #[error("the login holds no tokens")]
    Empty,
    #[error("the login has no {0} part")]
    MissingPart(&'static str),
    #[error("the login's {part} part is malformed at line {line}, column {column}")]
    Malformed {
        part: &'static str,
        line: usize,
        column: usize,
    },
    /// The app keeps a refresh token without the tokens it calls with, and can still renew them, so this
    /// is a login, not an empty one.
    #[error("the login holds a refresh token but no access token")]
    NoAccessToken,
    /// The part holds tokens, but none in a shape hotswap knows.
    #[error("the login's {0} part holds no token hotswap can read")]
    NoReadableToken(&'static str),
    /// A Codex login made with an API key, which hotswap doesn't manage.
    #[error("not a ChatGPT login")]
    NotChatGpt,
}

/// An app's login.
#[derive(Debug, Clone)]
pub(crate) enum Login {
    ClaudeCode(ClaudeCodeLogin),
    ClaudeDesktop(DesktopLogin),
    Codex(CodexLogin),
}

impl Login {
    /// Builds the app's login from its parts.
    ///
    /// # Errors
    ///
    /// Returns why the parts don't make a login for `app`.
    pub(crate) fn parse(app: App, parts: LoginParts) -> Result<Self, LoginError> {
        Ok(match app {
            App::ClaudeCode => Login::ClaudeCode(ClaudeCodeLogin::parse(parts)?),
            App::ClaudeDesktop => Login::ClaudeDesktop(DesktopLogin::parse(parts)?),
            App::Codex => Login::Codex(CodexLogin::parse(parts)?),
        })
    }

    pub(crate) fn app(&self) -> App {
        match self {
            Login::ClaudeCode(_) => App::ClaudeCode,
            Login::ClaudeDesktop(_) => App::ClaudeDesktop,
            Login::Codex(_) => App::Codex,
        }
    }

    pub(crate) fn parts(&self) -> &LoginParts {
        match self {
            Login::ClaudeCode(login) => &login.parts,
            Login::ClaudeDesktop(login) => &login.parts,
            Login::Codex(login) => &login.parts,
        }
    }

    /// When the login's refresh token expires, when the app records it.
    pub(crate) fn refresh_expires_at(&self) -> Option<Timestamp> {
        match self {
            Login::ClaudeCode(login) => login.refresh_expires_at,
            Login::ClaudeDesktop(_) | Login::Codex(_) => None,
        }
    }

    /// The token the app renews the login with. The desktop app's login has none hotswap uses.
    pub(crate) fn refresh_token(&self) -> Option<&Secret<String>> {
        match self {
            Login::ClaudeCode(login) => login.refresh_token.as_ref(),
            Login::ClaudeDesktop(_) => None,
            Login::Codex(login) => login.refresh_token.as_ref(),
        }
    }

    /// Whether both logins are renewed with the same refresh token, so they are the same session.
    pub(crate) fn shares_refresh_token(&self, other: &Login) -> bool {
        matches!((self.refresh_token(), other.refresh_token()), (Some(a), Some(b)) if a.expose() == b.expose())
    }

    /// Whether this login's tokens differ from `saved`'s, so the saved copy is out of date: Claude Code's
    /// access or refresh token, Codex's whole `auth.json`, or any part of the desktop app's login.
    pub(crate) fn differs_from(&self, saved: &Login) -> bool {
        match (self, saved) {
            (Login::ClaudeCode(new), Login::ClaudeCode(old)) => {
                new.access_token.expose() != old.access_token.expose()
                    || new.refresh_token.as_ref().map(Secret::expose) != old.refresh_token.as_ref().map(Secret::expose)
            }
            (Login::Codex(new), Login::Codex(old)) => new.parts.get(part::AUTH) != old.parts.get(part::AUTH),
            _ => !self.parts().same_as(saved.parts()),
        }
    }
}

/// A Claude Code login.
#[derive(Debug, Clone)]
pub(crate) struct ClaudeCodeLogin {
    pub(crate) access_token: Secret<String>,
    refresh_token: Option<Secret<String>>,
    pub(crate) expires_at: Option<Timestamp>,
    refresh_expires_at: Option<Timestamp>,
    /// What the login was granted; a renewal asks for the same.
    pub(crate) scopes: Vec<String>,
    /// The account `~/.claude.json` named beside the login. Running sessions write their own copy of
    /// that file back, so it can name another account than the token's.
    pub(crate) named_account: Option<Identity>,
    parts: LoginParts,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OauthFields {
    access_token: Option<Secret<String>>,
    refresh_token: Option<Secret<String>>,
    expires_at: Option<i64>,
    refresh_token_expires_at: Option<i64>,
    #[serde(default)]
    scopes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountFields {
    account_uuid: String,
    organization_uuid: String,
    email_address: Option<String>,
    display_name: Option<String>,
}

impl ClaudeCodeLogin {
    fn parse(parts: LoginParts) -> Result<Self, LoginError> {
        let oauth: OauthFields = read_part(&parts, part::OAUTH)?;
        let access_token = oauth
            .access_token
            .ok_or_else(|| empty_unless_renewable(oauth.refresh_token.as_ref()))?;
        let access_token = unless_blank(access_token, part::OAUTH)?;
        let named_account = match parts.get(part::ACCOUNT) {
            Some(_) => {
                let account: AccountFields = read_part(&parts, part::ACCOUNT)?;
                Some(Identity {
                    key: AccountKey::new(&account.account_uuid, &account.organization_uuid),
                    email: account.email_address,
                    display_name: account.display_name,
                })
            }
            None => None,
        };
        Ok(Self {
            access_token,
            refresh_token: oauth.refresh_token,
            expires_at: oauth.expires_at.and_then(from_millis),
            refresh_expires_at: oauth.refresh_token_expires_at.and_then(from_millis),
            scopes: oauth.scopes,
            named_account,
            parts,
        })
    }

    /// The same login with the renewed tokens in place of the old ones.
    ///
    /// # Errors
    ///
    /// Returns an error when the `oauth` part isn't a JSON object.
    pub(crate) fn renewed(&self, tokens: &RenewedTokens, now: Timestamp) -> Result<Self, LoginError> {
        let mut oauth: Map<String, Value> = read_part(&self.parts, part::OAUTH)?;
        oauth.insert("accessToken".into(), tokens.access_token.expose().as_str().into());
        oauth.insert("refreshToken".into(), tokens.refresh_token.expose().as_str().into());
        // An expiry the endpoint doesn't give again no longer holds for the new tokens, so it goes.
        for (key, lasts) in [
            (EXPIRES_AT, tokens.expires_in),
            (REFRESH_EXPIRES_AT, tokens.refresh_expires_in),
        ] {
            match lasts.and_then(|lasts| now.checked_add(lasts).ok()) {
                Some(at) => oauth.insert(key.into(), at.as_millisecond().into()),
                None => oauth.remove(key),
            };
        }
        let mut parts = self.parts.clone();
        parts.insert(part::OAUTH, to_bytes(&oauth));
        Self::parse(parts)
    }

    /// The name of the organization of the account `~/.claude.json` named beside the login, which Claude
    /// Code's dialogs show.
    pub(crate) fn organization_name(&self) -> Option<String> {
        let account: Map<String, Value> = read_part(&self.parts, part::ACCOUNT).ok()?;
        account.get(ORGANIZATION_NAME)?.as_str().map(str::to_owned)
    }

    /// The same login with `saved`'s account part, for when `~/.claude.json` named another account.
    #[must_use]
    pub(crate) fn with_account_of(&self, saved: &ClaudeCodeLogin) -> Self {
        let mut login = self.clone();
        if let Some(account) = saved.parts.get(part::ACCOUNT) {
            login.parts.insert(part::ACCOUNT, account.to_vec());
        }
        login.named_account.clone_from(&saved.named_account);
        login
    }
}

/// A Claude desktop app login.
#[derive(Debug, Clone)]
pub(crate) struct DesktopLogin {
    tokens: Vec<DesktopTokenEntry>,
    parts: LoginParts,
}

/// One of the desktop app's tokens.
#[derive(Debug, Clone)]
struct DesktopTokenEntry {
    /// The account its cache key names.
    account: Option<AccountKey>,
    token: Secret<String>,
    facts: DesktopToken,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DesktopTokenFields {
    token: Secret<String>,
    expires_at: Option<i64>,
    #[serde(default)]
    scopes: Vec<String>,
}

impl DesktopLogin {
    fn parse(parts: LoginParts) -> Result<Self, LoginError> {
        let stored = read_part::<Map<String, Value>>(&parts, part::OAUTH)?;
        if stored.is_empty() {
            return Err(LoginError::Empty);
        }
        let entries: Vec<(String, DesktopTokenFields)> = stored
            .into_iter()
            .filter_map(|(key, value)| Some((key, DesktopTokenFields::deserialize(value).ok()?)))
            .filter(|(_, fields)| !rules::is_blank_token(fields.token.expose()))
            .collect();
        // Tokens that can't be read aren't no login: a sign-in would clear them unsaved.
        if entries.is_empty() {
            return Err(LoginError::NoReadableToken(part::OAUTH));
        }
        if parts.get(part::COOKIES).is_none() {
            return Err(LoginError::MissingPart(part::COOKIES));
        }
        let tokens = entries
            .into_iter()
            .map(|(cache_key, fields)| DesktopTokenEntry {
                account: rules::desktop_account(&cache_key),
                token: fields.token,
                facts: DesktopToken {
                    expires_at: fields.expires_at.and_then(from_millis),
                    profile_scope: fields.scopes.iter().any(|scope| scope == "user:profile"),
                },
            })
            .collect();
        Ok(Self { tokens, parts })
    }

    /// The account the tokens' cache keys name, without a network call.
    pub(crate) fn account(&self) -> Option<&AccountKey> {
        self.tokens.iter().find_map(|entry| entry.account.as_ref())
    }

    /// The tokens to try, in order, as of `now`.
    pub(crate) fn tokens_to_try(&self, now: Timestamp) -> impl Iterator<Item = &Secret<String>> {
        let facts: Vec<DesktopToken> = self.tokens.iter().map(|entry| entry.facts).collect();
        rules::desktop_try_order(&facts, now)
            .into_iter()
            .map(|i| &self.tokens[i].token)
    }
}

/// A Codex login.
#[derive(Debug, Clone)]
pub(crate) struct CodexLogin {
    pub(crate) id_token: Secret<String>,
    pub(crate) access_token: Secret<String>,
    refresh_token: Option<Secret<String>>,
    /// The ChatGPT workspace ID that `auth.json` stores beside the tokens.
    pub(crate) workspace: Option<String>,
    parts: LoginParts,
}

#[derive(Deserialize)]
struct AuthFields {
    auth_mode: Option<String>,
    tokens: Option<TokenFields>,
}

#[derive(Deserialize)]
struct TokenFields {
    id_token: Option<Secret<String>>,
    access_token: Option<Secret<String>>,
    refresh_token: Option<Secret<String>>,
    account_id: Option<String>,
}

impl CodexLogin {
    fn parse(parts: LoginParts) -> Result<Self, LoginError> {
        let auth: AuthFields = read_part(&parts, part::AUTH)?;
        let tokens = auth.tokens.ok_or(LoginError::Empty)?;
        if !rules::is_chatgpt_login(auth.auth_mode.as_deref(), tokens.id_token.is_some()) {
            return Err(LoginError::NotChatGpt);
        }
        let (Some(id_token), Some(access_token)) = (tokens.id_token, tokens.access_token) else {
            return Err(empty_unless_renewable(tokens.refresh_token.as_ref()));
        };
        let access_token = unless_blank(access_token, part::AUTH)?;
        Ok(Self {
            id_token,
            access_token,
            refresh_token: tokens.refresh_token,
            workspace: tokens.account_id,
            parts,
        })
    }

    /// The same login with the renewed tokens in place of the old ones, as Codex writes them.
    ///
    /// # Errors
    ///
    /// Returns an error when `auth.json` isn't a JSON object.
    pub(crate) fn renewed(&self, tokens: &RenewedTokens, now: Timestamp) -> Result<Self, LoginError> {
        let mut auth: Map<String, Value> = read_part(&self.parts, part::AUTH)?;
        let stored = auth.entry("tokens").or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(stored) = stored {
            stored.insert("access_token".into(), tokens.access_token.expose().as_str().into());
            stored.insert("refresh_token".into(), tokens.refresh_token.expose().as_str().into());
            if let Some(id_token) = &tokens.id_token {
                stored.insert("id_token".into(), id_token.expose().as_str().into());
            }
        }
        auth.insert("last_refresh".into(), now.to_string().into());
        let mut parts = self.parts.clone();
        parts.insert(part::AUTH, to_bytes(&auth));
        Self::parse(parts)
    }
}

/// Why a login without the tokens it calls with isn't one: empty, unless a refresh token is left to renew
/// them with.
fn empty_unless_renewable(refresh_token: Option<&Secret<String>>) -> LoginError {
    match refresh_token {
        Some(_) => LoginError::NoAccessToken,
        None => LoginError::Empty,
    }
}

/// The access token, which mustn't be blank: a login holding a blank one is no more readable than one in an
/// unknown shape.
fn unless_blank(token: Secret<String>, part: &'static str) -> Result<Secret<String>, LoginError> {
    if rules::is_blank_token(token.expose()) {
        return Err(LoginError::NoReadableToken(part));
    }
    Ok(token)
}

fn read_part<T: DeserializeOwned>(parts: &LoginParts, name: &'static str) -> Result<T, LoginError> {
    let bytes = parts.get(name).ok_or(LoginError::MissingPart(name))?;
    serde_json::from_slice(bytes).map_err(|error| LoginError::Malformed {
        part: name,
        line: error.line(),
        column: error.column(),
    })
}

fn to_bytes(value: &Map<String, Value>) -> Vec<u8> {
    // A map of JSON values always serializes.
    serde_json::to_vec(value).unwrap_or_default()
}

fn from_millis(millis: i64) -> Option<Timestamp> {
    Timestamp::from_millisecond(millis).ok()
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;
    use serde_json::json;

    use super::*;

    fn now() -> Timestamp {
        "2026-11-07T12:00:00Z".parse().unwrap()
    }

    fn parts(entries: &[(&str, Value)]) -> LoginParts {
        let mut parts = LoginParts::new();
        for (name, value) in entries {
            parts.insert(*name, serde_json::to_vec(value).unwrap());
        }
        parts
    }

    fn claude_code(access: &str, refresh: &str) -> Login {
        Login::parse(
            App::ClaudeCode,
            parts(&[
                (
                    part::OAUTH,
                    json!({"accessToken": access, "refreshToken": refresh, "expiresAt": now().as_millisecond(), "refreshTokenExpiresAt": (now() + SignedDuration::from_hours(24 * 30)).as_millisecond(), "scopes": ["a"]}),
                ),
                (
                    part::ACCOUNT,
                    json!({"accountUuid": "u", "organizationUuid": "o", "emailAddress": "w@x.com", "displayName": "W"}),
                ),
            ]),
        )
        .unwrap()
    }

    fn codex(auth: &Value) -> Result<Login, LoginError> {
        Login::parse(App::Codex, parts(&[(part::AUTH, auth.clone())]))
    }

    fn chatgpt_auth(access: &str) -> Value {
        json!({"auth_mode": "chatgpt", "tokens": {"id_token": "id", "access_token": access, "refresh_token": "r", "account_id": "ws"}})
    }

    #[test]
    fn a_claude_code_login_reads_its_tokens_and_named_account() {
        let Login::ClaudeCode(login) = claude_code("a1", "r1") else {
            panic!()
        };
        assert_eq!(login.access_token.expose(), "a1");
        assert_eq!(login.refresh_token.unwrap().expose(), "r1");
        assert_eq!(login.expires_at, Some(now()));
        assert_eq!(login.scopes, ["a"]);
        let named = login.named_account.unwrap();
        assert_eq!(named.key, AccountKey::new("u", "o"));
        assert_eq!(named.email.as_deref(), Some("w@x.com"));
    }

    #[test]
    fn a_claude_code_login_reports_when_its_refresh_token_expires() {
        let login = claude_code("a1", "r1");
        assert_eq!(
            login.refresh_expires_at(),
            Some(now() + SignedDuration::from_hours(24 * 30))
        );
    }

    #[test]
    fn a_claude_code_login_without_an_access_token_is_empty() {
        let result = Login::parse(App::ClaudeCode, parts(&[(part::OAUTH, json!({}))]));
        assert_eq!(result.unwrap_err(), LoginError::Empty);
    }

    #[test]
    fn a_claude_code_login_with_only_a_refresh_token_is_not_empty() {
        let result = Login::parse(App::ClaudeCode, parts(&[(part::OAUTH, json!({"refreshToken": "r1"}))]));
        assert_eq!(result.unwrap_err(), LoginError::NoAccessToken);
    }

    #[test]
    fn a_codex_login_with_only_a_refresh_token_is_not_empty() {
        let auth = json!({"auth_mode": "chatgpt", "tokens": {"id_token": "id", "refresh_token": "r"}});
        assert_eq!(codex(&auth).unwrap_err(), LoginError::NoAccessToken);
    }

    #[test]
    fn a_claude_code_login_whose_access_token_is_blank_is_unreadable() {
        let blank = |oauth: Value| Login::parse(App::ClaudeCode, parts(&[(part::OAUTH, oauth)])).unwrap_err();
        assert_eq!(
            blank(json!({"accessToken": ""})),
            LoginError::NoReadableToken(part::OAUTH)
        );
        assert_eq!(
            blank(json!({"accessToken": " ", "refreshToken": "r1"})),
            LoginError::NoReadableToken(part::OAUTH)
        );
    }

    #[test]
    fn a_codex_login_whose_access_token_is_blank_is_unreadable() {
        assert_eq!(
            codex(&chatgpt_auth("")).unwrap_err(),
            LoginError::NoReadableToken(part::AUTH)
        );
    }

    #[test]
    fn a_malformed_part_is_reported_without_its_contents() {
        let mut bad = LoginParts::new();
        bad.insert(part::OAUTH, b"{\"accessToken\": \"secret".to_vec());
        let error = Login::parse(App::ClaudeCode, bad).unwrap_err();
        assert!(matches!(error, LoginError::Malformed { part: "oauth", .. }));
        assert!(!error.to_string().contains("secret"));
    }

    #[test]
    fn renewing_a_claude_code_login_replaces_its_tokens_and_keeps_the_rest() {
        let Login::ClaudeCode(login) = claude_code("a1", "r1") else {
            panic!()
        };
        let tokens = RenewedTokens {
            access_token: Secret::new("a2".into()),
            refresh_token: Secret::new("r2".into()),
            expires_in: Some(SignedDuration::from_hours(8)),
            refresh_expires_in: Some(SignedDuration::from_hours(7 * 24)),
            id_token: None,
        };
        let renewed = login.renewed(&tokens, now()).unwrap();
        assert_eq!(renewed.access_token.expose(), "a2");
        assert_eq!(renewed.refresh_token.as_ref().unwrap().expose(), "r2");
        assert_eq!(renewed.expires_at, Some(now() + SignedDuration::from_hours(8)));
        assert_eq!(
            renewed.refresh_expires_at,
            Some(now() + SignedDuration::from_hours(7 * 24))
        );
        let oauth: Value = serde_json::from_slice(renewed.parts.get(part::OAUTH).unwrap()).unwrap();
        assert_eq!(oauth["scopes"], json!(["a"]));
        assert!(renewed.named_account.is_some());
    }

    #[test]
    fn a_renewal_that_names_no_refresh_expiry_drops_the_old_one() {
        let Login::ClaudeCode(login) = claude_code("a1", "r1") else {
            panic!()
        };
        assert!(login.refresh_expires_at.is_some());
        let tokens = RenewedTokens {
            access_token: Secret::new("a2".into()),
            refresh_token: Secret::new("r2".into()),
            expires_in: None,
            refresh_expires_in: None,
            id_token: None,
        };
        assert_eq!(login.renewed(&tokens, now()).unwrap().refresh_expires_at, None);
    }

    #[test]
    fn claude_code_logins_differ_when_either_token_does() {
        let login = claude_code("a1", "r1");
        assert!(!login.differs_from(&claude_code("a1", "r1")));
        assert!(login.differs_from(&claude_code("a2", "r1")));
        assert!(login.differs_from(&claude_code("a1", "r2")));
    }

    #[test]
    fn logins_with_the_same_refresh_token_are_the_same_session() {
        assert!(claude_code("a1", "r1").shares_refresh_token(&claude_code("a2", "r1")));
        assert!(!claude_code("a1", "r1").shares_refresh_token(&claude_code("a1", "r2")));
    }

    #[test]
    fn a_codex_login_reads_its_tokens_and_workspace() {
        let Login::Codex(login) = codex(&chatgpt_auth("a1")).unwrap() else {
            panic!()
        };
        assert_eq!(login.access_token.expose(), "a1");
        assert_eq!(login.id_token.expose(), "id");
        assert_eq!(login.workspace.as_deref(), Some("ws"));
    }

    #[test]
    fn a_codex_api_key_login_is_refused() {
        let auth = json!({"auth_mode": "apikey", "OPENAI_API_KEY": "sk", "tokens": {"access_token": "a"}});
        assert_eq!(codex(&auth).unwrap_err(), LoginError::NotChatGpt);
    }

    #[test]
    fn a_codex_auth_json_without_tokens_is_empty() {
        assert_eq!(
            codex(&json!({"auth_mode": "chatgpt", "tokens": null})).unwrap_err(),
            LoginError::Empty
        );
    }

    #[test]
    fn codex_logins_differ_when_auth_json_does() {
        let login = codex(&chatgpt_auth("a1")).unwrap();
        assert!(!login.differs_from(&codex(&chatgpt_auth("a1")).unwrap()));
        assert!(login.differs_from(&codex(&chatgpt_auth("a2")).unwrap()));
    }

    #[test]
    fn renewing_a_codex_login_rewrites_auth_json_as_codex_does() {
        let Login::Codex(login) = codex(&chatgpt_auth("a1")).unwrap() else {
            panic!()
        };
        let tokens = RenewedTokens {
            access_token: Secret::new("a2".into()),
            refresh_token: Secret::new("r2".into()),
            expires_in: None,
            refresh_expires_in: None,
            id_token: Some(Secret::new("id2".into())),
        };
        let renewed = login.renewed(&tokens, now()).unwrap();
        assert_eq!(renewed.access_token.expose(), "a2");
        assert_eq!(renewed.id_token.expose(), "id2");
        let auth: Value = serde_json::from_slice(renewed.parts.get(part::AUTH).unwrap()).unwrap();
        assert_eq!(auth["tokens"]["account_id"], "ws");
        assert_eq!(auth["last_refresh"], now().to_string());
    }

    fn desktop() -> Login {
        let mut login = parts(&[(
            part::OAUTH,
            json!({
                "acct:u|c:o:old": {"token": "t1", "expiresAt": (now() + SignedDuration::from_hours(1)).as_millisecond()},
                "acct:u|c:o:profile": {"token": "t2", "expiresAt": (now() + SignedDuration::from_mins(5)).as_millisecond(), "scopes": ["user:profile"]},
                "acct:u|c:o:gone": {"token": "t3", "expiresAt": now().as_millisecond()},
            }),
        )]);
        login.insert(part::COOKIES, b"sqlite".to_vec());
        Login::parse(App::ClaudeDesktop, login).unwrap()
    }

    #[test]
    fn a_desktop_login_names_its_account_from_a_cache_key() {
        let Login::ClaudeDesktop(login) = desktop() else {
            panic!()
        };
        assert_eq!(login.account(), Some(&AccountKey::new("u", "o")));
    }

    #[test]
    fn a_desktop_login_tries_its_unexpired_tokens_profile_scope_first() {
        let Login::ClaudeDesktop(login) = desktop() else {
            panic!()
        };
        let order: Vec<&str> = login.tokens_to_try(now()).map(|t| t.expose().as_str()).collect();
        assert_eq!(order, ["t2", "t1"]);
    }

    #[test]
    fn a_desktop_login_with_tokens_but_none_readable_is_not_empty() {
        let with = |tokens: Value| {
            let mut login = parts(&[(part::OAUTH, tokens)]);
            login.insert(part::COOKIES, b"sqlite".to_vec());
            Login::parse(App::ClaudeDesktop, login)
        };
        assert_eq!(with(json!({})).unwrap_err(), LoginError::Empty);
        let error = with(json!({"k": {"value": "secret"}})).unwrap_err();
        assert_eq!(error, LoginError::NoReadableToken(part::OAUTH));
        assert!(!error.to_string().contains("secret"));
    }

    #[test]
    fn a_desktop_login_whose_only_token_is_blank_is_unreadable() {
        let mut login = parts(&[(part::OAUTH, json!({"k": {"token": ""}}))]);
        login.insert(part::COOKIES, b"sqlite".to_vec());
        assert_eq!(
            Login::parse(App::ClaudeDesktop, login).unwrap_err(),
            LoginError::NoReadableToken(part::OAUTH)
        );
    }

    #[test]
    fn a_desktop_login_uses_the_readable_token_when_another_accounts_token_is_blank() {
        let mut login = parts(&[(
            part::OAUTH,
            json!({
                "acct:a|c:other:profile": {"token": " \t", "scopes": ["user:profile"]},
                "acct:z|c:mine:usage": {"token": "usable"},
            }),
        )]);
        login.insert(part::COOKIES, b"sqlite".to_vec());
        let Login::ClaudeDesktop(login) = Login::parse(App::ClaudeDesktop, login).unwrap() else {
            panic!("expected a desktop login");
        };

        assert_eq!(login.account(), Some(&AccountKey::new("z", "mine")));
        let tokens: Vec<_> = login
            .tokens_to_try(now())
            .map(|token| token.expose().as_str())
            .collect();
        assert_eq!(tokens, ["usable"]);
    }

    #[test]
    fn a_desktop_login_needs_its_cookies() {
        let result = Login::parse(
            App::ClaudeDesktop,
            parts(&[(part::OAUTH, json!({"k": {"token": "t"}}))]),
        );
        assert_eq!(result.unwrap_err(), LoginError::MissingPart(part::COOKIES));
    }
}
