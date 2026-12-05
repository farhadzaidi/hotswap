//! Setting remote up: the orchestrator's folder, mode, and title; the account the remote config signs in
//! to; the mirror of your Claude Code setup into the remote config; and which folders Claude Code trusts.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::model::AccountKey;
use crate::refusal::RemoteRefusal;
use crate::setup::hook_files::{self, Program, ShapeError};

/// The remote config's folder, inside hotswap's state folder.
pub const CONFIG_FOLDER: &str = "claude-remote";

/// The orchestrator's title when setup is given none.
pub const DEFAULT_TITLE: &str = "Remote orchestrator";

/// The entries of your Claude Code folder that the remote config links to, when they exist.
pub const LINKED: [&str; 6] = ["projects", "CLAUDE.md", "skills", "agents", "commands", "plugins"];

/// Conversations and memory. A session resumes in either config only when both share it, so it is always
/// linked, and a remote config with a `projects` folder of its own is refused.
const PROJECTS: &str = "projects";

/// The key of a `.claude.json`'s settings for each folder, by the folder's path.
const PROJECTS_KEY: &str = "projects";
/// The key in a folder's settings that says you trusted it.
const TRUSTED_KEY: &str = "hasTrustDialogAccepted";
/// The key of a `.claude.json`'s MCP servers.
const MCP_SERVERS_KEY: &str = "mcpServers";

/// A Claude Code permission mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionMode {
    AcceptEdits,
    Auto,
    BypassPermissions,
    Default,
    DontAsk,
    Plan,
}

impl PermissionMode {
    pub const ALL: [Self; 6] = [
        Self::AcceptEdits,
        Self::Auto,
        Self::BypassPermissions,
        Self::Default,
        Self::DontAsk,
        Self::Plan,
    ];

    /// The mode as Claude Code names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AcceptEdits => "acceptEdits",
            Self::Auto => "auto",
            Self::BypassPermissions => "bypassPermissions",
            Self::Default => "default",
            Self::DontAsk => "dontAsk",
            Self::Plan => "plan",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
}

impl fmt::Display for PermissionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What `settings.json` keeps of remote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSettings {
    /// Where the orchestrator works.
    pub folder: PathBuf,
    pub mode: PermissionMode,
    /// The orchestrator's name in the Claude app. Older settings files keep it under `name`, so that key
    /// still reads.
    #[serde(alias = "name")]
    pub title: String,
}

/// What a setup request asks for. Each `None` keeps the current choice, or takes the default the first time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetupRequest {
    pub folder: Option<PathBuf>,
    pub mode: Option<String>,
    pub title: Option<String>,
    /// The folder the client runs in, which the orchestrator works in the first time.
    pub client_folder: Option<PathBuf>,
}

/// Your own Claude Code setup, as setup reads it.
#[derive(Debug, Clone, Copy)]
pub struct Yours<'a> {
    pub home: &'a Path,
    /// `~/.claude/settings.json`, or `null` when it is missing.
    pub settings: &'a Value,
    /// `~/.claude.json`, or `null` when it is missing.
    pub config: &'a Value,
}

/// Why a folder can't hold the orchestrator or a new remote session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderProblem {
    /// Claude Code never saves folder trust in your home folder.
    Home,
    /// Neither the folder nor one above it is trusted in `~/.claude.json`.
    Untrusted,
    /// The request named no folder, and none was kept.
    NotGiven,
    /// There is no folder at that path.
    NotAFolder,
}

/// The settings setup keeps: the request's choices, else the current ones, else the defaults.
///
/// # Errors
///
/// Refuses an unknown mode, and a folder the orchestrator can't work in.
pub fn choose(
    request: &SetupRequest,
    current: Option<&RemoteSettings>,
    yours: Yours,
) -> Result<RemoteSettings, RemoteRefusal> {
    let mode = match &request.mode {
        Some(given) => {
            PermissionMode::parse(given).ok_or_else(|| RemoteRefusal::PermissionMode { given: given.clone() })?
        }
        None => current.map_or_else(|| default_mode(yours.settings), |current| current.mode),
    };
    let title = request
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .or_else(|| current.map(|current| current.title.clone()))
        .unwrap_or_else(|| DEFAULT_TITLE.to_owned());
    let folder = request
        .folder
        .clone()
        .or_else(|| current.map(|current| current.folder.clone()))
        .or_else(|| request.client_folder.clone());
    let refused = |folder: PathBuf, why| RemoteRefusal::FolderRefused { folder, why };
    let Some(folder) = folder else {
        return Err(refused(PathBuf::new(), FolderProblem::NotGiven));
    };
    if folder == yours.home {
        return Err(refused(folder, FolderProblem::Home));
    }
    if !trusted(yours.config, &folder) {
        return Err(refused(folder, FolderProblem::Untrusted));
    }
    Ok(RemoteSettings { folder, mode, title })
}

/// Your own default permission mode, or `default`.
fn default_mode(settings: &Value) -> PermissionMode {
    settings
        .pointer("/permissions/defaultMode")
        .and_then(Value::as_str)
        .and_then(PermissionMode::parse)
        .unwrap_or(PermissionMode::Default)
}

/// Whether a config's `.claude.json` trusts `folder`: it, or a folder above it, has
/// `hasTrustDialogAccepted`.
pub fn trusted(config: &Value, folder: &Path) -> bool {
    let Some(projects) = config.get(PROJECTS_KEY) else {
        return false;
    };
    folder.ancestors().any(|folder| {
        folder
            .to_str()
            .and_then(|key| projects.get(key))
            .and_then(|project| project.get(TRUSTED_KEY))
            .and_then(Value::as_bool)
            == Some(true)
    })
}

/// A saved `claude-code` account setup can sign the remote config in to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedAccount {
    pub name: String,
    pub key: AccountKey,
    pub email: Option<String>,
    pub reserve: bool,
}

/// What setup does about the remote account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountPlan {
    /// The remote config is signed in to the right account: go on.
    SignedIn,
    /// Sign the remote config in to this account first.
    SignIn(SavedAccount),
}

/// What setup asks of the account, and what it found.
#[derive(Debug, Clone, Copy)]
pub struct AccountAsk<'a> {
    /// The account the remote config is signed in to now.
    pub signed_in: Option<&'a RemoteAccount>,
    /// The saved account the request names.
    pub asked: Option<&'a str>,
    pub saved: &'a [SavedAccount],
    /// The person confirmed an account that isn't a reserve account.
    pub confirmed: bool,
    /// The sign-in step ran, whatever became of it.
    pub after_sign_in: bool,
}

/// Whether setup can go on, must sign in first, or is refused, and why.
///
/// # Errors
///
/// Refuses a missing or unknown account, an unconfirmed account that isn't a reserve account, another
/// account than the one signed in, and a sign-in that ended without a login or on another account.
pub fn account_plan(ask: AccountAsk) -> Result<AccountPlan, RemoteRefusal> {
    let found = ask.asked.map(|name| ask.saved.iter().find(|saved| saved.name == name));
    let needed = || RemoteRefusal::AccountNeeded {
        given: ask.asked.map(str::to_owned),
        accounts: ask.saved.to_vec(),
    };
    match (ask.signed_in, found) {
        (Some(_), None) => Ok(AccountPlan::SignedIn),
        (Some(signed_in), Some(Some(asked))) if asked.key == signed_in.key => Ok(AccountPlan::SignedIn),
        (Some(signed_in), Some(Some(asked))) if ask.after_sign_in => Err(RemoteRefusal::WrongAccount {
            expected: Box::new(asked.clone()),
            got: Box::new(signed_in.clone()),
        }),
        (Some(signed_in), Some(Some(asked))) => Err(RemoteRefusal::OtherAccount {
            signed_in: Box::new(signed_in.clone()),
            asked: Box::new(asked.clone()),
        }),
        (None, _) if ask.after_sign_in => Err(RemoteRefusal::SignInIncomplete),
        (_, Some(None)) | (None, None) => Err(needed()),
        (None, Some(Some(asked))) if !asked.reserve && !ask.confirmed => Err(RemoteRefusal::NotReserve {
            account: Box::new(asked.clone()),
        }),
        (None, Some(Some(asked))) => Ok(AccountPlan::SignIn(asked.clone())),
    }
}

/// Whether removing the remote config folder would remove `~/.claude` with it: hotswap never deletes a
/// folder that holds it.
pub fn holds_yours(remote_config: &Path, yours: &Path) -> bool {
    yours.starts_with(remote_config)
}

/// What the remote config has where a link goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Missing,
    /// A link to your entry already.
    Linked,
    /// A link to somewhere else.
    OtherLink,
    /// A file or folder of its own.
    Own,
}

/// One entry to link: whether yours exists, and what the remote config has there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkFacts {
    pub name: &'static str,
    pub yours_exists: bool,
    pub remote: LinkState,
}

/// What the mirror does with one entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkStep {
    /// Point the remote config's entry at yours, replacing a link elsewhere. `create_yours` makes your
    /// folder first.
    Link { create_yours: bool },
    /// Leave the remote config's own entry, and say so.
    Keep,
}

/// The link steps for the entries of [`LINKED`]. Entries already linked, and yours that don't exist, need
/// nothing.
///
/// # Errors
///
/// Refuses a remote config whose `projects` is a folder of its own.
pub fn link_steps(facts: &[LinkFacts], remote_config: &Path) -> Result<Vec<(&'static str, LinkStep)>, RemoteRefusal> {
    let mut steps = Vec::new();
    for fact in facts {
        let projects = fact.name == PROJECTS;
        match fact.remote {
            LinkState::Own if projects => {
                return Err(RemoteRefusal::ProjectsFolder {
                    path: remote_config.join(PROJECTS),
                });
            }
            LinkState::Own if fact.yours_exists => steps.push((fact.name, LinkStep::Keep)),
            LinkState::Missing | LinkState::OtherLink if fact.yours_exists || projects => {
                steps.push((
                    fact.name,
                    LinkStep::Link {
                        create_yours: !fact.yours_exists,
                    },
                ));
            }
            LinkState::Linked | LinkState::Own | LinkState::Missing | LinkState::OtherLink => {}
        }
    }
    Ok(steps)
}

/// The remote config's `settings.json`: yours without hotswap's hooks, with the remote hooks, and with
/// bypass mode's warning skipped when bypass is your default or the orchestrator's mode.
///
/// # Errors
///
/// Returns an error when your settings' hooks don't have the shape Claude Code writes.
pub fn remote_settings_file(yours: &Value, mode: PermissionMode, program: Program) -> Result<Value, ShapeError> {
    let mut root = yours.as_object().cloned().unwrap_or_default();
    hook_files::remove(&mut root)?;
    hook_files::install_remote(&mut root, program)?;
    if mode == PermissionMode::BypassPermissions || default_mode(yours) == PermissionMode::BypassPermissions {
        root.insert("skipDangerousModePermissionPrompt".into(), true.into());
    }
    Ok(Value::Object(root))
}

/// The remote config's `.claude.json`: its own keys, such as its sign-in, plus your trusted folders and
/// MCP servers, with onboarding and the Remote Control consent screen marked done.
pub fn remote_config_file(yours: &Value, remote: &Value) -> Value {
    let mut root = remote.as_object().cloned().unwrap_or_default();
    let mut projects = root
        .get(PROJECTS_KEY)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let trusted = yours
        .get(PROJECTS_KEY)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, project)| project.get(TRUSTED_KEY).and_then(Value::as_bool) == Some(true));
    for (folder, _) in trusted {
        let entry = projects
            .entry(folder.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(entry) = entry.as_object_mut() {
            entry.insert(TRUSTED_KEY.into(), true.into());
        } else {
            *entry = serde_json::json!({TRUSTED_KEY: true});
        }
    }
    root.insert(PROJECTS_KEY.into(), Value::Object(projects));
    let servers = yours
        .get(MCP_SERVERS_KEY)
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    root.insert(MCP_SERVERS_KEY.into(), servers);
    root.insert("hasCompletedOnboarding".into(), true.into());
    root.insert("remoteDialogSeen".into(), true.into());
    Value::Object(root)
}

/// The account a config folder is signed in to, from `oauthAccount` in its `.claude.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAccount {
    pub key: AccountKey,
    pub email: String,
}

/// The remote account, or `None` while the remote config isn't signed in.
pub fn remote_account(remote_config: &Value) -> Option<RemoteAccount> {
    let account = remote_config.get("oauthAccount")?;
    let field = |name| {
        account
            .get(name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    Some(RemoteAccount {
        key: AccountKey::new(field("accountUuid")?, field("organizationUuid")?),
        email: field("emailAddress")?.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::setup::hook_files::Platform;

    const PROGRAM: Program = Program::new("/u/.local/bin/hotswap", Platform::Unix);

    fn yours<'a>(settings: &'a Value, config: &'a Value) -> Yours<'a> {
        Yours {
            home: Path::new("/u"),
            settings,
            config,
        }
    }

    fn trusting(folders: &[&str]) -> Value {
        let projects: Map<String, Value> = folders
            .iter()
            .map(|folder| ((*folder).to_owned(), json!({"hasTrustDialogAccepted": true})))
            .collect();
        json!({"projects": projects})
    }

    fn request(client_folder: &str) -> SetupRequest {
        SetupRequest {
            client_folder: Some(PathBuf::from(client_folder)),
            ..SetupRequest::default()
        }
    }

    #[test]
    fn the_first_setup_takes_the_client_folder_your_default_mode_and_the_default_name() {
        let settings = json!({"permissions": {"defaultMode": "acceptEdits"}});
        let config = trusting(&["/u/src"]);
        let chosen = choose(&request("/u/src/app"), None, yours(&settings, &config)).unwrap();
        assert_eq!(
            chosen,
            RemoteSettings {
                folder: PathBuf::from("/u/src/app"),
                mode: PermissionMode::AcceptEdits,
                title: DEFAULT_TITLE.to_owned(),
            }
        );
    }

    #[test]
    fn a_later_setup_keeps_what_it_is_not_given() {
        let config = trusting(&["/u/src"]);
        let current = RemoteSettings {
            folder: PathBuf::from("/u/src/orchestrator"),
            mode: PermissionMode::Plan,
            title: "Phone".into(),
        };
        let chosen = choose(&request("/u/src/other"), Some(&current), yours(&Value::Null, &config)).unwrap();
        assert_eq!(chosen, current);
        let renamed = SetupRequest {
            title: Some("Desk".into()),
            mode: Some("dontAsk".into()),
            ..request("/u/src/other")
        };
        let chosen = choose(&renamed, Some(&current), yours(&Value::Null, &config)).unwrap();
        assert_eq!((chosen.title.as_str(), chosen.mode), ("Desk", PermissionMode::DontAsk));
    }

    #[test]
    fn the_home_folder_an_untrusted_folder_and_an_unknown_mode_are_refused() {
        let config = trusting(&["/u/src"]);
        let refusal = |request: &SetupRequest| choose(request, None, yours(&Value::Null, &config)).unwrap_err();
        assert_eq!(
            refusal(&request("/u")),
            RemoteRefusal::FolderRefused {
                folder: PathBuf::from("/u"),
                why: FolderProblem::Home
            }
        );
        assert_eq!(
            refusal(&request("/tmp/x")),
            RemoteRefusal::FolderRefused {
                folder: PathBuf::from("/tmp/x"),
                why: FolderProblem::Untrusted
            }
        );
        let bad_mode = SetupRequest {
            mode: Some("yolo".into()),
            ..request("/u/src")
        };
        assert_eq!(
            refusal(&bad_mode),
            RemoteRefusal::PermissionMode { given: "yolo".into() }
        );
        assert!(matches!(
            refusal(&SetupRequest::default()),
            RemoteRefusal::FolderRefused {
                why: FolderProblem::NotGiven,
                ..
            }
        ));
    }

    #[test]
    fn a_trust_mark_that_is_false_does_not_count() {
        let config = json!({"projects": {"/u/src": {"hasTrustDialogAccepted": false}}});
        assert!(!trusted(&config, Path::new("/u/src/app")));
    }

    fn facts(name: &'static str, yours_exists: bool, remote: LinkState) -> LinkFacts {
        LinkFacts {
            name,
            yours_exists,
            remote,
        }
    }

    #[test]
    fn projects_is_always_linked_and_other_entries_only_when_yours_exist() {
        let steps = link_steps(
            &[
                facts("projects", false, LinkState::Missing),
                facts("CLAUDE.md", true, LinkState::OtherLink),
                facts("skills", false, LinkState::Missing),
                facts("agents", true, LinkState::Linked),
                facts("commands", true, LinkState::Own),
            ],
            Path::new("/r"),
        )
        .unwrap();
        assert_eq!(
            steps,
            [
                ("projects", LinkStep::Link { create_yours: true }),
                ("CLAUDE.md", LinkStep::Link { create_yours: false }),
                ("commands", LinkStep::Keep),
            ]
        );
    }

    #[test]
    fn a_remote_config_with_its_own_projects_folder_is_refused() {
        let refusal = link_steps(&[facts("projects", true, LinkState::Own)], Path::new("/r")).unwrap_err();
        assert_eq!(
            refusal,
            RemoteRefusal::ProjectsFolder {
                path: PathBuf::from("/r/projects")
            }
        );
    }

    #[test]
    fn the_remote_settings_swap_hotswaps_hooks_for_the_remote_hooks() {
        let yours = json!({
            "model": "opus",
            "hooks": {"Stop": [{"hooks": [
                {"type": "command", "command": "/u/.local/bin/hotswap hook claude-code stop", "asyncRewake": true},
                {"type": "command", "command": "notify-me"}
            ]}]}
        });
        let file = remote_settings_file(&yours, PermissionMode::Default, PROGRAM).unwrap();
        assert_eq!(file["model"], "opus");
        let stop = file["hooks"]["Stop"].as_array().unwrap();
        let commands: Vec<&str> = stop
            .iter()
            .flat_map(|group| group["hooks"].as_array().unwrap())
            .map(|hook| hook["command"].as_str().unwrap())
            .collect();
        assert_eq!(
            commands,
            ["notify-me", "/u/.local/bin/hotswap hook claude-code remote-stop"]
        );
        let failure = &file["hooks"]["StopFailure"][0];
        assert_eq!(failure["matcher"], "rate_limit");
        assert_eq!(
            failure["hooks"][0],
            json!({"type": "command", "command": "/u/.local/bin/hotswap hook claude-code remote-stop-failure"})
        );
        assert!(file.get("skipDangerousModePermissionPrompt").is_none());
    }

    #[test]
    fn bypass_mode_skips_its_warning_when_it_is_your_default_or_the_orchestrators() {
        let bypass = json!({"permissions": {"defaultMode": "bypassPermissions"}});
        let skips = |yours: &Value, mode| {
            remote_settings_file(yours, mode, PROGRAM).unwrap()["skipDangerousModePermissionPrompt"] == true
        };
        assert!(skips(&bypass, PermissionMode::Default));
        assert!(skips(&Value::Null, PermissionMode::BypassPermissions));
        assert!(!skips(&Value::Null, PermissionMode::Plan));
    }

    #[test]
    fn the_remote_config_file_keeps_its_own_keys_and_takes_your_trust_and_servers() {
        let yours = json!({
            "projects": {"/u/a": {"hasTrustDialogAccepted": true, "history": [1]}, "/u/b": {}},
            "mcpServers": {"docs": {"command": "docs-mcp"}},
            "oauthAccount": {"emailAddress": "me@work.example"}
        });
        let remote = json!({"oauthAccount": {"emailAddress": "phone@home.example"}, "projects": {"/u/a": {"x": 1}}});
        let file = remote_config_file(&yours, &remote);
        assert_eq!(
            file,
            json!({
                "oauthAccount": {"emailAddress": "phone@home.example"},
                "projects": {"/u/a": {"x": 1, "hasTrustDialogAccepted": true}},
                "mcpServers": {"docs": {"command": "docs-mcp"}},
                "hasCompletedOnboarding": true,
                "remoteDialogSeen": true
            })
        );
        assert_eq!(remote_config_file(&yours, &file), file);
    }

    fn saved(name: &str, reserve: bool) -> SavedAccount {
        SavedAccount {
            name: name.into(),
            key: AccountKey::new(name, "org"),
            email: Some(format!("{name}@x.example")),
            reserve,
        }
    }

    fn signed_in_to(name: &str) -> RemoteAccount {
        RemoteAccount {
            key: AccountKey::new(name, "org"),
            email: format!("{name}@x.example"),
        }
    }

    fn ask<'a>(
        signed_in: Option<&'a RemoteAccount>,
        asked: Option<&'a str>,
        saved: &'a [SavedAccount],
    ) -> AccountAsk<'a> {
        AccountAsk {
            signed_in,
            asked,
            saved,
            confirmed: false,
            after_sign_in: false,
        }
    }

    #[test]
    fn a_signed_in_remote_config_goes_on_without_a_name_or_with_its_own() {
        let saved = [saved("phone", true), saved("work", false)];
        let phone = signed_in_to("phone");
        assert_eq!(account_plan(ask(Some(&phone), None, &saved)), Ok(AccountPlan::SignedIn));
        assert_eq!(
            account_plan(ask(Some(&phone), Some("phone"), &saved)),
            Ok(AccountPlan::SignedIn)
        );
    }

    #[test]
    fn another_account_than_the_signed_in_one_is_refused_and_after_a_sign_in_is_the_wrong_one() {
        let saved = [saved("phone", true), saved("work", false)];
        let work = signed_in_to("work");
        assert_eq!(
            account_plan(ask(Some(&work), Some("phone"), &saved)),
            Err(RemoteRefusal::OtherAccount {
                signed_in: Box::new(work.clone()),
                asked: Box::new(saved[0].clone()),
            })
        );
        let after = AccountAsk {
            after_sign_in: true,
            ..ask(Some(&work), Some("phone"), &saved)
        };
        assert_eq!(
            account_plan(after),
            Err(RemoteRefusal::WrongAccount {
                expected: Box::new(saved[0].clone()),
                got: Box::new(work.clone()),
            })
        );
    }

    #[test]
    fn a_sign_in_that_left_no_login_is_incomplete() {
        let saved = [saved("phone", true)];
        let after = AccountAsk {
            after_sign_in: true,
            ..ask(None, Some("phone"), &saved)
        };
        assert_eq!(account_plan(after), Err(RemoteRefusal::SignInIncomplete));
    }

    #[test]
    fn a_missing_or_unknown_name_lists_the_saved_accounts() {
        let saved = [saved("phone", true)];
        assert_eq!(
            account_plan(ask(None, None, &saved)),
            Err(RemoteRefusal::AccountNeeded {
                given: None,
                accounts: saved.to_vec(),
            })
        );
        assert_eq!(
            account_plan(ask(None, Some("nobody"), &saved)),
            Err(RemoteRefusal::AccountNeeded {
                given: Some("nobody".into()),
                accounts: saved.to_vec(),
            })
        );
    }

    #[test]
    fn a_reserve_account_or_a_confirmed_one_signs_in_and_any_other_needs_a_confirmation() {
        let saved = [saved("phone", true), saved("work", false)];
        assert_eq!(
            account_plan(ask(None, Some("phone"), &saved)),
            Ok(AccountPlan::SignIn(saved[0].clone()))
        );
        assert_eq!(
            account_plan(ask(None, Some("work"), &saved)),
            Err(RemoteRefusal::NotReserve {
                account: Box::new(saved[1].clone()),
            })
        );
        let confirmed = AccountAsk {
            confirmed: true,
            ..ask(None, Some("work"), &saved)
        };
        assert_eq!(account_plan(confirmed), Ok(AccountPlan::SignIn(saved[1].clone())));
    }

    #[test]
    fn a_remote_config_folder_holds_yours_only_when_yours_is_inside_it() {
        assert!(holds_yours(Path::new("/u"), Path::new("/u/.claude")));
        assert!(holds_yours(Path::new("/u/.claude"), Path::new("/u/.claude")));
        assert!(!holds_yours(Path::new("/data/claude-remote"), Path::new("/u/.claude")));
        assert!(!holds_yours(Path::new("/u/.claude/remote"), Path::new("/u/.claude")));
    }

    #[test]
    fn the_remote_account_comes_from_the_oauth_account() {
        let config = json!({"oauthAccount": {"accountUuid": "a1", "organizationUuid": "o1", "emailAddress": "p@x"}});
        assert_eq!(
            remote_account(&config),
            Some(RemoteAccount {
                key: AccountKey::new("a1", "o1"),
                email: "p@x".into()
            })
        );
        assert_eq!(remote_account(&json!({"oauthAccount": {"accountUuid": "a1"}})), None);
        assert_eq!(remote_account(&Value::Null), None);
    }
}
