//! Claude Code's session-account check. Claude Code records in each session the account it started on,
//! and stops a session whose account differs from the signed-in one unless the move between the two is
//! approved in `~/.claude.json`. A switch changes the account under running sessions, so hotswap keeps
//! every move between two saved accounts approved there, with `knownAccounts` so Claude Code's dialogs can
//! name the accounts, and turns the dialog off in Claude Code's `settings.json`.
//!
//! Nothing here reads or writes a file: the rules work on the files' parsed JSON.

use serde_json::{Map, Value};
use thiserror::Error;

use crate::model::AccountKey;

/// The variable that turns Claude Code's session-account dialog off, and the value `install` gives it.
pub const DIALOG_VARIABLE: &str = "CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG";
pub const DIALOG_OFF: &str = "1";

/// The key of the variables Claude Code's settings set in every session.
const ENV_KEY: &str = "env";

/// The keys of `~/.claude.json` hotswap keeps: the approved moves, and the accounts Claude Code can name.
const MOVES_KEY: &str = "approvedAccountMoves";
const KNOWN_KEY: &str = "knownAccounts";
/// A known account's keys: its email, and its organizations' names by organization UUID.
const EMAIL_KEY: &str = "emailAddress";
const ORGANIZATIONS_KEY: &str = "organizations";
/// The signed-in account's profile, and the keys of it that name its organization.
const OAUTH_ACCOUNT_KEY: &str = "oauthAccount";
const ORGANIZATION_UUID_KEY: &str = "organizationUuid";
const ORGANIZATION_NAME_KEY: &str = "organizationName";

/// How Claude Code names an account signed in with `/login` or `claude auth login` in a move.
const SIGN_IN_KIND: &str = "login";

/// A saved `claude-code` account, as the approvals name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveAccount {
    pub key: AccountKey,
    pub email: Option<String>,
    /// The organization's name as the account's saved login records it.
    pub organization_name: Option<String>,
}

/// The account's UUID and its organization's, from its key; `None` for a key without both, which an
/// Anthropic sign-in always gives.
fn uuids(key: &AccountKey) -> Option<(&str, &str)> {
    let (account, organization) = key.as_str().split_once('/')?;
    (!account.is_empty() && !organization.is_empty() && !organization.contains('/')).then_some((account, organization))
}

/// Claude Code's name for a move of a session from the account `from` to `to`, as its dialog's "don't ask
/// again" records it. Each direction is a move of its own.
fn move_key(from: (&str, &str), to: (&str, &str)) -> String {
    format!("{SIGN_IN_KIND}:{}:{}>{SIGN_IN_KIND}:{}:{}", from.0, from.1, to.0, to.1)
}

/// Every move between two different accounts among `keys`, in both directions, in the keys' order.
fn moves_between<'a>(keys: impl IntoIterator<Item = &'a AccountKey>) -> Vec<String> {
    let mut sides: Vec<(&str, &str)> = Vec::new();
    for side in keys.into_iter().filter_map(uuids) {
        if !sides.contains(&side) {
            sides.push(side);
        }
    }
    sides
        .iter()
        .flat_map(|&from| {
            sides
                .iter()
                .filter(move |&&to| to != from)
                .map(move |&to| move_key(from, to))
        })
        .collect()
}

/// Claude Code's config `config` with every move between the `saved` accounts approved and each of them in
/// `knownAccounts`, and without the moves between an account in `removed` and a saved one. Approvals
/// between other accounts stay, as does every other key.
pub fn with_moves(config: &Map<String, Value>, saved: &[MoveAccount], removed: &[AccountKey]) -> Map<String, Value> {
    let saved: Vec<&MoveAccount> = saved.iter().filter(|account| uuids(&account.key).is_some()).collect();
    let keys: Vec<&AccountKey> = saved.iter().map(|account| &account.key).collect();

    let mut moves = object(config.get(MOVES_KEY));
    for gone in removed.iter().filter(|gone| !keys.contains(gone)).filter_map(uuids) {
        for side in keys.iter().filter_map(|key| uuids(key)) {
            moves.remove(&move_key(gone, side));
            moves.remove(&move_key(side, gone));
        }
    }
    for name in moves_between(keys.iter().copied()) {
        moves.insert(name, Value::Bool(true));
    }

    let mut known = object(config.get(KNOWN_KEY));
    for account in saved {
        let Some((account_uuid, organization_uuid)) = uuids(&account.key) else {
            continue;
        };
        let mut was = object(known.get(account_uuid));
        let mut organizations = object(was.get(ORGANIZATIONS_KEY));
        let signed_in = config
            .get(OAUTH_ACCOUNT_KEY)
            .filter(|profile| profile.get(ORGANIZATION_UUID_KEY).and_then(Value::as_str) == Some(organization_uuid))
            .and_then(|profile| profile.get(ORGANIZATION_NAME_KEY))
            .and_then(Value::as_str);
        // What Claude Code recorded wins, so hotswap never undoes a newer name it wrote.
        let organization = [
            organizations.get(organization_uuid).and_then(Value::as_str),
            account.organization_name.as_deref(),
            signed_in,
        ]
        .into_iter()
        .flatten()
        .find(|name| !name.is_empty() && *name != organization_uuid)
        .unwrap_or(organization_uuid)
        .to_owned();
        organizations.insert(organization_uuid.to_owned(), Value::String(organization));
        let recorded_email = was.get(EMAIL_KEY).is_some_and(|email| !email.is_null());
        if let Some(email) = account
            .email
            .as_deref()
            .filter(|email| !recorded_email && !email.is_empty())
        {
            was.insert(EMAIL_KEY.to_owned(), Value::String(email.to_owned()));
        }
        was.insert(ORGANIZATIONS_KEY.to_owned(), Value::Object(organizations));
        known.insert(account_uuid.to_owned(), Value::Object(was));
    }

    let mut config = config.clone();
    // A config without either key gets it only when there is something to keep in it.
    for (key, value) in [(MOVES_KEY, moves), (KNOWN_KEY, known)] {
        if config.contains_key(key) || !value.is_empty() {
            config.insert(key.to_owned(), Value::Object(value));
        }
    }
    config
}

/// The value as an object to build on; anything else counts as empty, and is replaced.
fn object(value: Option<&Value>) -> Map<String, Value> {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

/// What `~/.claude.json` lacks for the saved accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gaps {
    /// The moves between the saved accounts, in both directions.
    pub moves: usize,
    /// Those not approved.
    pub unapproved: usize,
    /// The saved accounts whose organization `knownAccounts` doesn't name.
    pub unnamed: usize,
}

/// What `config` lacks for the saved accounts `saved`.
pub fn gaps<'a>(config: &Map<String, Value>, saved: impl IntoIterator<Item = &'a AccountKey> + Clone) -> Gaps {
    let moves = moves_between(saved.clone());
    let approved = |name: &String| config.get(MOVES_KEY).and_then(|moves| moves.get(name)) == Some(&Value::Bool(true));
    let named = |(account, organization): (&str, &str)| {
        config
            .get(KNOWN_KEY)
            .and_then(|known| known.get(account))
            .and_then(|known| known.get(ORGANIZATIONS_KEY))
            .and_then(|organizations| organizations.get(organization))
            .and_then(Value::as_str)
            .is_some_and(|name| !name.is_empty())
    };
    Gaps {
        moves: moves.len(),
        unapproved: moves.iter().filter(|name| !approved(name)).count(),
        unnamed: saved
            .into_iter()
            .filter_map(uuids)
            .filter(|&uuids| !named(uuids))
            .count(),
    }
}

/// Claude Code settings whose `env` isn't an object of variables. hotswap then leaves the file alone.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("\"{ENV_KEY}\" isn't an object of variables; fix it, then run hotswap install again")]
pub struct EnvShapeError;

/// Whether Claude Code's settings turn the session-account dialog off in every session.
pub fn dialog_off(settings: &Map<String, Value>) -> bool {
    settings.get(ENV_KEY).and_then(|env| env.get(DIALOG_VARIABLE)) == Some(&Value::from(DIALOG_OFF))
}

/// Turns the session-account dialog off in Claude Code's settings, keeping the rest of `env`. Returns whether
/// anything changed.
///
/// # Errors
///
/// Returns an error, and changes nothing, when `env` isn't an object.
pub fn turn_dialog_off(settings: &mut Map<String, Value>) -> Result<bool, EnvShapeError> {
    if dialog_off(settings) {
        return Ok(false);
    }
    let env = settings
        .entry(ENV_KEY)
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(EnvShapeError)?;
    env.insert(DIALOG_VARIABLE.to_owned(), Value::from(DIALOG_OFF));
    Ok(true)
}

/// Removes the dialog's variable from Claude Code's settings while it still holds the value `install`
/// writes, so a value set to something else stays; `env` goes when nothing is left in it. Returns whether
/// anything changed.
pub fn remove_dialog_setting(settings: &mut Map<String, Value>) -> bool {
    if !dialog_off(settings) {
        return false;
    }
    let Some(env) = settings.get_mut(ENV_KEY).and_then(Value::as_object_mut) else {
        return false;
    };
    env.remove(DIALOG_VARIABLE);
    if env.is_empty() {
        settings.remove(ENV_KEY);
    }
    true
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn key(account: &str) -> AccountKey {
        AccountKey::new(account, &format!("org-{account}"))
    }

    fn account(name: &str) -> MoveAccount {
        MoveAccount {
            key: key(name),
            email: Some(format!("{name}@example.com")),
            organization_name: None,
        }
    }

    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            other => panic!("not an object: {other}"),
        }
    }

    #[test]
    fn every_move_between_two_saved_accounts_is_approved_in_both_directions() {
        let config = with_moves(&Map::new(), &[account("a"), account("b"), account("c")], &[]);
        let moves = config["approvedAccountMoves"].as_object().unwrap();
        assert_eq!(moves.len(), 6);
        for (from, to) in [("a", "b"), ("b", "a"), ("a", "c"), ("c", "a"), ("b", "c"), ("c", "b")] {
            let name = format!("login:{from}:org-{from}>login:{to}:org-{to}");
            assert_eq!(moves.get(&name), Some(&json!(true)), "{name}");
        }
    }

    #[test]
    fn saved_accounts_are_known_by_email_and_organization() {
        let config = with_moves(&Map::new(), &[account("a"), account("b")], &[]);
        assert_eq!(
            config["knownAccounts"],
            json!({
                "a": {"emailAddress": "a@example.com", "organizations": {"org-a": "org-a"}},
                "b": {"emailAddress": "b@example.com", "organizations": {"org-b": "org-b"}},
            })
        );
    }

    #[test]
    fn what_claude_code_recorded_wins_over_what_hotswap_knows() {
        let config = object(json!({
            "knownAccounts": {"a": {"emailAddress": "old@example.com", "organizations": {"org-a": "Recorded"}, "other": 1}},
            "oauthAccount": {"organizationUuid": "org-a", "organizationName": "Signed in"},
        }));
        let saved = MoveAccount {
            organization_name: Some(String::from("Saved")),
            ..account("a")
        };
        let config = with_moves(&config, &[saved, account("b")], &[]);
        assert_eq!(
            config["knownAccounts"]["a"],
            json!({"emailAddress": "old@example.com", "organizations": {"org-a": "Recorded"}, "other": 1})
        );
    }

    #[test]
    fn an_organization_is_named_by_the_saved_login_then_the_signed_in_profile_then_its_uuid() {
        let signed_in = object(json!({"oauthAccount": {"organizationUuid": "org-a", "organizationName": "Signed in"}}));
        let saved = MoveAccount {
            organization_name: Some(String::from("Saved")),
            ..account("a")
        };
        let organization = |config: &Map<String, Value>, account: MoveAccount| {
            with_moves(config, &[account], &[])["knownAccounts"]["a"]["organizations"]["org-a"].clone()
        };
        assert_eq!(organization(&signed_in, saved.clone()), json!("Saved"));
        assert_eq!(organization(&signed_in, account("a")), json!("Signed in"));
        assert_eq!(organization(&Map::new(), account("a")), json!("org-a"));
        // A recorded name that is only the UUID gives way to a real one.
        let uuid_only = object(json!({"knownAccounts": {"a": {"organizations": {"org-a": "org-a"}}}}));
        assert_eq!(organization(&uuid_only, saved), json!("Saved"));
    }

    #[test]
    fn a_removed_account_loses_only_its_moves_with_the_accounts_still_saved() {
        let before = with_moves(
            &object(json!({"approvedAccountMoves": {"login:x:org-x>login:y:org-y": true}})),
            &[account("a"), account("b"), account("c")],
            &[],
        );
        let after = with_moves(&before, &[account("a"), account("b")], &[key("c")]);
        let moves: Vec<&str> = after["approvedAccountMoves"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut sorted = moves.clone();
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            [
                "login:a:org-a>login:b:org-b",
                "login:b:org-b>login:a:org-a",
                "login:x:org-x>login:y:org-y",
            ]
        );
        // What Claude Code knows of the account stays.
        assert!(after["knownAccounts"].get("c").is_some());
    }

    #[test]
    fn a_removal_of_an_account_saved_again_keeps_its_moves() {
        let config = with_moves(&Map::new(), &[account("a"), account("b")], &[key("b")]);
        assert_eq!(config["approvedAccountMoves"].as_object().unwrap().len(), 2);
    }

    #[test]
    fn every_other_key_stays_and_an_up_to_date_config_is_unchanged() {
        let config = object(json!({"numStartups": 3, "oauthAccount": {"accountUuid": "a"}}));
        let synced = with_moves(&config, &[account("a"), account("b")], &[]);
        assert_eq!(synced["numStartups"], json!(3));
        assert_eq!(synced["oauthAccount"], json!({"accountUuid": "a"}));
        assert_eq!(with_moves(&synced, &[account("a"), account("b")], &[]), synced);
    }

    #[test]
    fn a_config_gets_neither_key_when_there_is_nothing_to_keep_in_it() {
        let config = object(json!({"theme": "dark"}));
        assert_eq!(with_moves(&config, &[], &[]), config);
        let one = with_moves(&config, &[account("a")], &[]);
        assert!(!one.contains_key("approvedAccountMoves"));
        assert!(one.contains_key("knownAccounts"));
    }

    #[test]
    fn a_key_without_an_organization_is_left_out() {
        let odd = MoveAccount {
            key: AccountKey::from(String::from("odd")),
            email: None,
            organization_name: None,
        };
        let config = with_moves(&Map::new(), &[odd, account("a")], &[]);
        assert!(!config.contains_key("approvedAccountMoves"));
        assert_eq!(config["knownAccounts"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn gaps_count_the_moves_not_approved_and_the_accounts_not_named() {
        let keys = [key("a"), key("b"), key("c")];
        let empty = gaps(&Map::new(), &keys);
        assert_eq!(
            empty,
            Gaps {
                moves: 6,
                unapproved: 6,
                unnamed: 3
            }
        );
        let synced = with_moves(&Map::new(), &[account("a"), account("b"), account("c")], &[]);
        assert_eq!(
            gaps(&synced, &keys),
            Gaps {
                moves: 6,
                unapproved: 0,
                unnamed: 0
            }
        );
        let mut partial = synced.clone();
        partial["approvedAccountMoves"]["login:a:org-a>login:b:org-b"] = json!(false);
        partial["knownAccounts"]["c"]["organizations"]["org-c"] = json!("");
        assert_eq!(
            gaps(&partial, &keys),
            Gaps {
                moves: 6,
                unapproved: 1,
                unnamed: 1
            }
        );
    }

    #[test]
    fn turning_the_dialog_off_keeps_the_other_variables() {
        let mut settings = object(json!({"env": {"OTHER": "x"}, "hooks": {}}));
        assert!(turn_dialog_off(&mut settings).unwrap());
        assert_eq!(
            Value::Object(settings.clone()),
            json!({"env": {"OTHER": "x", "CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "1"}, "hooks": {}})
        );
        assert!(dialog_off(&settings));
        assert!(!turn_dialog_off(&mut settings).unwrap());
    }

    #[test]
    fn turning_the_dialog_off_overrides_another_value_and_refuses_an_env_that_isnt_an_object() {
        let mut settings = object(json!({"env": {"CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "0"}}));
        assert!(!dialog_off(&settings));
        assert!(turn_dialog_off(&mut settings).unwrap());
        assert!(dialog_off(&settings));
        let mut odd = object(json!({"env": "x"}));
        assert_eq!(turn_dialog_off(&mut odd), Err(EnvShapeError));
        assert_eq!(Value::Object(odd), json!({"env": "x"}));
    }

    #[test]
    fn the_dialog_setting_is_removed_only_while_it_holds_the_value_install_writes() {
        let mut ours = object(json!({"env": {"CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "1"}, "theme": "dark"}));
        assert!(remove_dialog_setting(&mut ours));
        assert_eq!(Value::Object(ours), json!({"theme": "dark"}));

        let mut kept = object(json!({"env": {"CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "1", "OTHER": "x"}}));
        assert!(remove_dialog_setting(&mut kept));
        assert_eq!(Value::Object(kept), json!({"env": {"OTHER": "x"}}));

        let mut changed = object(json!({"env": {"CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "true"}}));
        assert!(!remove_dialog_setting(&mut changed));
        assert_eq!(
            Value::Object(changed),
            json!({"env": {"CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "true"}})
        );
    }
}
