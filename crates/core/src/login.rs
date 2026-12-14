//! Rules about logins: when a token counts as expired, when a saved copy is overwritten, and whom a
//! login's tokens name without asking the service.

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{AccountKey, App};
use crate::time::shift;

/// Claude Code renews a token this close to expiring, so hotswap treats it as expired already.
const CLAUDE_CODE_EXPIRY_MARGIN: SignedDuration = SignedDuration::from_secs(60);

/// A login that expires within this long gets a warning in `list` and `doctor`. hotswap renews saved
/// `claude-code` logins sooner ([`RENEW_BEFORE`]), so the warning means those renewals failed.
pub const EXPIRY_WARNING: SignedDuration = SignedDuration::from_hours(3 * 24);

/// hotswap renews a saved `claude-code` login whose refresh token expires within this long. The days
/// between it and [`EXPIRY_WARNING`] give a failing renewal several more tries before anyone is warned.
pub const RENEW_BEFORE: SignedDuration = SignedDuration::from_hours(5 * 24);

/// A renewal before expiry is tried again this long after the last try: one that failed, found the app
/// using the login, or renewed it to a refresh token that expires within [`RENEW_BEFORE`] already.
pub const RENEW_RETRY: SignedDuration = SignedDuration::from_hours(24);

/// What decides when a saved `claude-code` login is renewed before it expires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenewalFacts {
    /// When its refresh token expires, when known.
    pub expires_at: Option<Timestamp>,
    pub signed_out: bool,
    /// It is the account the app was last seen using. The app renews that login itself.
    pub last_active: bool,
    /// The last time hotswap tried to renew it before expiry.
    pub last_try: Option<Timestamp>,
}

/// When a saved login's renewal before expiry is due: [`RENEW_BEFORE`] before its refresh token expires,
/// and no sooner than [`RENEW_RETRY`] after the last try. `None` for a login hotswap doesn't renew: one
/// the app uses, one that is signed out, and one whose expiry is unknown.
pub fn renewal_due(facts: &RenewalFacts) -> Option<Timestamp> {
    if facts.signed_out || facts.last_active {
        return None;
    }
    let due = shift(facts.expires_at?, -RENEW_BEFORE);
    Some(facts.last_try.map_or(due, |tried| due.max(shift(tried, RENEW_RETRY))))
}

/// A sign-in that isn't finished within this long ends by itself.
pub const SIGN_IN_LIFETIME: SignedDuration = SignedDuration::from_mins(30);

/// `claude`'s arguments that sign Claude Code in.
pub const CLAUDE_SIGN_IN_ARGS: [&str; 2] = ["auth", "login"];

/// The claims object in an OpenAI token that carries the ChatGPT IDs.
const OPENAI_AUTH_CLAIM: &str = "https://api.openai.com/auth";

/// Whose login it is: the account, and what the service says to call it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub key: AccountKey,
    pub email: Option<String>,
    pub display_name: Option<String>,
}

/// Whether an access token can't be used any more. A token with no known expiry is tried.
pub fn access_expired(app: App, expires_at: Option<Timestamp>, now: Timestamp) -> bool {
    let margin = match app {
        App::ClaudeCode => CLAUDE_CODE_EXPIRY_MARGIN,
        App::ClaudeDesktop | App::Codex => SignedDuration::ZERO,
    };
    expires_at.is_some_and(|at| at <= shift(now, margin))
}

/// Why hotswap is saving an app's active login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveReason {
    /// Keeping the saved copy current: a login file changed, or a command looked at the login.
    Refresh,
    /// The login is about to be replaced by a switch or a sign-in.
    Outgoing,
    /// The login was just signed in to.
    SignIn,
}

/// Whether the active login replaces the account's saved copy, given whether their tokens differ. The
/// desktop app's files lag behind its memory while it runs, so only a switch or a sign-in saves them.
pub fn overwrites_saved(app: App, reason: SaveReason, differs: bool) -> bool {
    differs && !(app == App::ClaudeDesktop && reason == SaveReason::Refresh)
}

/// The account a desktop app token belongs to, from its cache key: `acct:<account>|<client>:<organization>:…`.
pub fn desktop_account(cache_key: &str) -> Option<AccountKey> {
    let (account, rest) = cache_key.strip_prefix("acct:")?.split_once('|')?;
    let (_client, rest) = rest.split_once(':')?;
    let (organization, _) = rest.split_once(':')?;
    (!account.is_empty() && !organization.is_empty()).then(|| AccountKey::new(account, organization))
}

/// Whether to note that the desktop app's chat is signed out: its cookies hold no claude.ai session.
/// Only while the app is closed, because a running app can hold its newest cookies in memory, and only
/// when the app has a login, since "not logged in" says more.
pub fn chat_signed_out(has_login: bool, app_running: bool, chat_session: Option<bool>) -> bool {
    has_login && !app_running && chat_session == Some(false)
}

/// What usage reads need to know about one of the desktop app's tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopToken {
    pub expires_at: Option<Timestamp>,
    pub profile_scope: bool,
}

/// The order to try the desktop app's tokens in: only unexpired ones, those with the `user:profile`
/// scope first, then the newest first. Returns indexes into `tokens`.
pub fn desktop_try_order(tokens: &[DesktopToken], now: Timestamp) -> Vec<usize> {
    let mut order: Vec<usize> = (0..tokens.len())
        .filter(|&i| !access_expired(App::ClaudeDesktop, tokens[i].expires_at, now))
        .collect();
    order.sort_by_key(|&i| {
        let token = tokens[i];
        (
            !token.profile_scope,
            std::cmp::Reverse(token.expires_at.unwrap_or(Timestamp::MAX)),
        )
    });
    order
}

/// Whether an access token is blank. A blank one authorizes nothing, so a login that holds one is one
/// hotswap can't read, never one to save over a working copy.
pub fn is_blank_token(token: &str) -> bool {
    token.trim().is_empty()
}

/// Whether a Codex `auth.json` holds a ChatGPT login. hotswap manages only those, never API keys.
pub fn is_chatgpt_login(auth_mode: Option<&str>, has_id_token: bool) -> bool {
    auth_mode == Some("chatgpt") && has_id_token
}

/// Whom a Codex `id_token` names, from its claims. The IDs come from the OpenAI auth claim, falling back
/// to `sub` and to the workspace ID that `auth.json` stores beside the token. The signature isn't checked:
/// this only reads whom the token names.
pub fn codex_identity(claims: &Value, stored_workspace: Option<&str>) -> Option<Identity> {
    fn text(value: Option<&Value>) -> Option<&str> {
        value.and_then(Value::as_str).filter(|s| !s.is_empty())
    }
    let auth = claims.get(OPENAI_AUTH_CLAIM);
    let user = text(auth.and_then(|auth| auth.get("chatgpt_user_id"))).or_else(|| text(claims.get("sub")))?;
    let workspace = text(auth.and_then(|auth| auth.get("chatgpt_account_id"))).or(stored_workspace)?;
    Some(Identity {
        key: AccountKey::new(user, workspace),
        email: text(claims.get("email")).map(str::to_owned),
        display_name: text(claims.get("name")).map(str::to_owned),
    })
}

/// When a token expires, from its `exp` claim in seconds.
pub fn token_expiry(claims: &Value) -> Option<Timestamp> {
    Timestamp::from_second(claims.get("exp")?.as_i64()?).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::testing::{in_minutes, now};

    fn days(days: i64) -> SignedDuration {
        SignedDuration::from_hours(days * 24)
    }

    fn expiring_in(days_left: i64) -> RenewalFacts {
        RenewalFacts {
            expires_at: Some(now() + days(days_left)),
            signed_out: false,
            last_active: false,
            last_try: None,
        }
    }

    #[test]
    fn a_saved_login_is_due_for_renewal_five_days_before_it_expires() {
        assert_eq!(renewal_due(&expiring_in(7)), Some(now() + days(2)));
        assert_eq!(renewal_due(&expiring_in(5)), Some(now()));
        assert_eq!(renewal_due(&expiring_in(1)), Some(now() - days(4)));
    }

    #[test]
    fn a_renewal_is_tried_again_a_day_after_the_last_try() {
        let tried = RenewalFacts {
            last_try: Some(now() - SignedDuration::from_hours(2)),
            ..expiring_in(4)
        };
        assert_eq!(renewal_due(&tried), Some(now() + SignedDuration::from_hours(22)));
        let long_ago = RenewalFacts {
            last_try: Some(now() - days(3)),
            ..expiring_in(4)
        };
        assert_eq!(renewal_due(&long_ago), Some(now() - days(1)));
    }

    #[test]
    fn the_active_a_signed_out_or_an_undated_login_is_never_renewed_before_expiry() {
        let active = RenewalFacts {
            last_active: true,
            ..expiring_in(1)
        };
        let signed_out = RenewalFacts {
            signed_out: true,
            ..expiring_in(1)
        };
        let undated = RenewalFacts {
            expires_at: None,
            ..expiring_in(1)
        };
        assert_eq!(renewal_due(&active), None);
        assert_eq!(renewal_due(&signed_out), None);
        assert_eq!(renewal_due(&undated), None);
    }

    #[test]
    fn chat_is_noted_signed_out_only_for_a_closed_app_with_a_login_and_no_session() {
        assert!(chat_signed_out(true, false, Some(false)));
        assert!(!chat_signed_out(true, true, Some(false)));
        assert!(!chat_signed_out(false, false, Some(false)));
        assert!(!chat_signed_out(true, false, Some(true)));
        assert!(!chat_signed_out(true, false, None));
    }

    #[test]
    fn a_claude_code_token_expiring_within_a_minute_counts_as_expired() {
        let soon = Some(now() + SignedDuration::from_secs(60));
        let later = Some(now() + SignedDuration::from_secs(61));
        assert!(access_expired(App::ClaudeCode, soon, now()));
        assert!(!access_expired(App::ClaudeCode, later, now()));
    }

    #[test]
    fn other_apps_tokens_expire_exactly_at_their_expiry() {
        for app in [App::ClaudeDesktop, App::Codex] {
            assert!(access_expired(app, Some(now()), now()));
            assert!(!access_expired(app, Some(now() + SignedDuration::from_secs(1)), now()));
        }
    }

    #[test]
    fn a_token_with_no_known_expiry_is_not_expired() {
        assert!(!access_expired(App::ClaudeCode, None, now()));
    }

    #[test]
    fn a_changed_login_overwrites_its_saved_copy() {
        for app in [App::ClaudeCode, App::Codex] {
            assert!(overwrites_saved(app, SaveReason::Refresh, true));
        }
        assert!(!overwrites_saved(App::ClaudeCode, SaveReason::Refresh, false));
    }

    #[test]
    fn the_desktop_app_login_is_saved_only_by_a_switch_or_sign_in() {
        assert!(!overwrites_saved(App::ClaudeDesktop, SaveReason::Refresh, true));
        assert!(overwrites_saved(App::ClaudeDesktop, SaveReason::Outgoing, true));
        assert!(overwrites_saved(App::ClaudeDesktop, SaveReason::SignIn, true));
    }

    #[test]
    fn a_desktop_cache_key_names_the_account_and_organization() {
        assert_eq!(
            desktop_account("acct:user-1|client-9:org-2:scopes"),
            Some(AccountKey::new("user-1", "org-2"))
        );
    }

    #[test]
    fn a_malformed_desktop_cache_key_names_no_one() {
        for key in [
            "user-1|client:org:",
            "acct:user-1",
            "acct:user-1|client",
            "acct:|c:org:",
            "acct:u|c::",
        ] {
            assert_eq!(desktop_account(key), None, "{key}");
        }
    }

    fn token(expires_in_minutes: i64, profile_scope: bool) -> DesktopToken {
        DesktopToken {
            expires_at: Some(in_minutes(expires_in_minutes)),
            profile_scope,
        }
    }

    #[test]
    fn desktop_tokens_are_tried_profile_scope_first_then_newest_first() {
        let tokens = [token(10, false), token(30, false), token(5, true), token(20, true)];
        assert_eq!(desktop_try_order(&tokens, now()), vec![3, 2, 1, 0]);
    }

    #[test]
    fn expired_desktop_tokens_are_never_tried() {
        let tokens = [token(-1, true), token(0, false), token(1, false)];
        assert_eq!(desktop_try_order(&tokens, now()), vec![2]);
    }

    #[test]
    fn a_token_of_only_whitespace_is_blank() {
        assert!(is_blank_token(""));
        assert!(is_blank_token(" \n"));
        assert!(!is_blank_token("t"));
    }

    #[test]
    fn only_a_chatgpt_login_with_an_id_token_is_accepted() {
        assert!(is_chatgpt_login(Some("chatgpt"), true));
        assert!(!is_chatgpt_login(Some("chatgpt"), false));
        assert!(!is_chatgpt_login(Some("apikey"), true));
        assert!(!is_chatgpt_login(None, true));
    }

    #[test]
    fn a_codex_identity_comes_from_the_openai_auth_claim() {
        let claims = json!({
            "sub": "sub-1",
            "email": "w@x.com",
            "name": "Work",
            OPENAI_AUTH_CLAIM: {"chatgpt_user_id": "user-1", "chatgpt_account_id": "ws-1"},
        });
        assert_eq!(
            codex_identity(&claims, Some("ws-stored")),
            Some(Identity {
                key: AccountKey::new("user-1", "ws-1"),
                email: Some("w@x.com".into()),
                display_name: Some("Work".into()),
            })
        );
    }

    #[test]
    fn a_codex_identity_falls_back_to_sub_and_the_stored_workspace() {
        let claims = json!({"sub": "sub-1"});
        let identity = codex_identity(&claims, Some("ws-stored")).unwrap();
        assert_eq!(identity.key, AccountKey::new("sub-1", "ws-stored"));
        assert_eq!(identity.email, None);
    }

    #[test]
    fn a_codex_token_without_a_workspace_names_no_one() {
        assert_eq!(codex_identity(&json!({"sub": "sub-1"}), None), None);
        assert_eq!(codex_identity(&json!({}), Some("ws")), None);
    }

    #[test]
    fn a_token_expiry_comes_from_its_exp_claim() {
        assert_eq!(token_expiry(&json!({"exp": now().as_second()})), Some(now()));
        assert_eq!(token_expiry(&json!({"exp": "soon"})), None);
        assert_eq!(token_expiry(&json!({})), None);
    }
}
