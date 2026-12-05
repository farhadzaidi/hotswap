//! Setting remote up: the settings, the remote account's sign-in, the mirror of your Claude Code setup,
//! and the orchestrator. Also the mirror again when the daemon starts, which an install or update causes.

use hotswap_core::paths::{CLAUDE_JSON_FILE, CLAUDE_SETTINGS_FILE};
use hotswap_core::refusal::RemoteRefusal;
use hotswap_core::remote::command::{ClaudeCommand, Config};
use hotswap_core::remote::moves as move_rules;
use hotswap_core::remote::setup::{
    self as rules, AccountAsk, AccountPlan, LinkStep, RemoteAccount, RemoteSettings, SavedAccount, SetupRequest, Yours,
};
use hotswap_core::setup::hook_files::{Platform, Program};

use super::{APP, OrchestratorChange, OrchestratorState};
use crate::engine::{Engine, EngineError};
use crate::ports::{ClaudeCli, PortError, Ports, RemoteConfig};
use crate::timers::Timer;

/// What setup asks about the account, beside the settings.
#[derive(Debug, Clone, Default)]
pub(crate) struct AccountRequest {
    pub(crate) name: Option<String>,
    pub(crate) confirm_unreserved: bool,
    pub(crate) after_sign_in: bool,
}

/// What setup did.
pub(crate) struct SetUp {
    pub(crate) settings: RemoteSettings,
    pub(crate) changed: Vec<String>,
    pub(crate) kept: Vec<String>,
    pub(crate) account: Option<RemoteAccount>,
    /// The step that signs the remote config in, and the account it must sign in to, while it isn't.
    pub(crate) sign_in: Option<(ClaudeCommand, SavedAccount)>,
    pub(crate) orchestrator: Option<OrchestratorSetUp>,
}

/// What setup did to the orchestrator, once the remote config is signed in.
pub(crate) struct OrchestratorSetUp {
    pub(crate) change: OrchestratorChange,
    /// Whether it started a new conversation.
    pub(crate) new_conversation: bool,
    /// How it stands now.
    pub(crate) state: OrchestratorState,
}

impl<P: Ports> Engine<P> {
    /// `remote.setup`: the settings, the account, the mirror, and once signed in, the orchestrator.
    pub(crate) async fn remote_setup(
        &mut self,
        request: SetupRequest,
        ask: AccountRequest,
    ) -> Result<SetUp, EngineError> {
        let config = self.ports.remote_config();
        let yours = config
            .your_files()
            .await
            .map_err(EngineError::port("read your Claude Code setup"))?;
        let home = config.home();
        let settings = rules::choose(
            &request,
            self.settings.remote.as_ref(),
            Yours {
                home: &home,
                settings: &yours.settings,
                config: &yours.config,
            },
        )?;
        let signed_in = self.remote_account().await?;
        let saved = self.saved_accounts();
        let plan = rules::account_plan(AccountAsk {
            signed_in: signed_in.as_ref(),
            asked: ask.name.as_deref(),
            saved: &saved,
            confirmed: ask.confirm_unreserved,
            after_sign_in: ask.after_sign_in,
        });
        let first = self.settings.remote.is_none();
        match plan {
            Err(refusal @ (RemoteRefusal::WrongAccount { .. } | RemoteRefusal::SignInIncomplete)) => {
                if matches!(refusal, RemoteRefusal::WrongAccount { .. }) {
                    self.sign_remote_out().await;
                }
                if first {
                    self.remove_remote_folder().await;
                }
                Err(refusal.into())
            }
            Err(refusal) => Err(refusal.into()),
            Ok(AccountPlan::SignIn(account)) => {
                let (changed, kept) = self.mirror(&settings).await?;
                let command = move_rules::login_command(&config.folder(), account.email.as_deref());
                Ok(SetUp {
                    settings,
                    changed,
                    kept,
                    account: None,
                    sign_in: Some((command, account)),
                    orchestrator: None,
                })
            }
            Ok(AccountPlan::SignedIn) => {
                let (changed, kept) = self.mirror(&settings).await?;
                self.settings.remote = Some(settings.clone());
                let (change, new_conversation) = self.ensure_orchestrator(&settings).await?;
                let remote = self.running(Config::Remote).await?;
                let state = self.orchestrator_state(&remote);
                self.log(&format!(
                    "{APP}: remote: set up the orchestrator \"{}\" in {} ({})",
                    settings.title,
                    settings.folder.display(),
                    settings.mode
                ));
                Ok(SetUp {
                    settings,
                    changed,
                    kept,
                    account: signed_in,
                    sign_in: None,
                    orchestrator: Some(OrchestratorSetUp {
                        change,
                        new_conversation,
                        state,
                    }),
                })
            }
        }
    }

    /// The saved `claude-code` accounts setup can sign in to, in saved order.
    fn saved_accounts(&self) -> Vec<SavedAccount> {
        self.state
            .logins(APP)
            .map(|(saved, _)| SavedAccount {
                name: saved.account.name.to_string(),
                key: saved.account.key.clone(),
                email: saved.account.email.clone(),
                reserve: self.settings.is_reserve(APP, &saved.account.key),
            })
            .collect()
    }

    /// Signs the remote config out: `claude auth logout`, and the login Claude Code keeps for it in the
    /// password store, which the logout may leave.
    pub(crate) async fn sign_remote_out(&self) {
        let config = self.ports.remote_config();
        if let Err(error) = self
            .ports
            .claude_cli()
            .run(&move_rules::logout_command(&config.folder()))
            .await
        {
            self.log(&format!("{APP}: remote: claude auth logout failed: {error}"));
        }
        if let Err(error) = config.forget_login().await {
            self.log(&format!(
                "{APP}: remote: couldn't remove the remote config's login: {error}"
            ));
        }
    }

    /// Removes the remote config folder, unless it holds your own Claude Code folder. Returns whether it
    /// removed it.
    pub(crate) async fn remove_remote_folder(&self) -> bool {
        let config = self.ports.remote_config();
        if rules::holds_yours(&config.folder(), &config.yours()) {
            self.log(&format!(
                "{APP}: remote: kept {}, which holds your own Claude Code folder",
                config.folder().display()
            ));
            return false;
        }
        match config.remove().await {
            Ok(()) => true,
            Err(error) => {
                self.log(&format!("{APP}: remote: couldn't remove the remote config: {error}"));
                false
            }
        }
    }

    /// Mirrors your Claude Code setup into the remote config: the links, its `settings.json`, and its
    /// `.claude.json`, each written only when it would change. Returns the entries it changed, and those it
    /// kept as the folder's own.
    pub(crate) async fn mirror(&self, settings: &RemoteSettings) -> Result<(Vec<String>, Vec<String>), EngineError> {
        let config = self.ports.remote_config();
        let read = EngineError::port("read the remote config");
        let yours = config
            .your_files()
            .await
            .map_err(EngineError::port("read your Claude Code setup"))?;
        let links = config.links().await.map_err(read)?;
        let mut changed = Vec::new();
        let mut kept = Vec::new();
        for (name, step) in rules::link_steps(&links, &config.folder())? {
            match step {
                LinkStep::Link { create_yours } => {
                    config
                        .link(name, create_yours)
                        .await
                        .map_err(EngineError::port("link the remote config to yours"))?;
                    changed.push(name.to_owned());
                }
                LinkStep::Keep => kept.push(name.to_owned()),
            }
        }
        let program = config.program();
        let program = program.to_string_lossy();
        let wanted = rules::remote_settings_file(
            &yours.settings,
            settings.mode,
            Program::new(&program, Platform::CURRENT),
        )
        .map_err(|error| EngineError::port("mirror your settings.json")(PortError::new(error.to_string())))?;
        if config
            .settings()
            .await
            .map_err(EngineError::port("read the remote config"))?
            != wanted
        {
            config
                .write_settings(&wanted)
                .await
                .map_err(EngineError::port("write the remote config"))?;
            changed.push(CLAUDE_SETTINGS_FILE.to_owned());
        }
        let current = config
            .config()
            .await
            .map_err(EngineError::port("read the remote config"))?;
        let wanted = rules::remote_config_file(&yours.config, &current);
        if current != wanted {
            config
                .write_config(&wanted)
                .await
                .map_err(EngineError::port("write the remote config"))?;
            changed.push(CLAUDE_JSON_FILE.to_owned());
        }
        Ok((changed, kept))
    }

    /// When the daemon starts: the attaches of the run before are gone, and while remote is set up, the
    /// mirror is refreshed, since a new build may write other hooks, and the orchestrator's checks resume.
    pub(crate) fn start_remote(&mut self) {
        self.clear_attaches();
        if self.settings.remote.is_some() {
            let now = self.now();
            self.timers.add(now, Timer::RefreshMirror);
        }
        self.arm_remote_checks();
    }

    /// Mirrors your Claude Code setup into the remote config again, so a new build's mirror reaches it.
    pub(crate) async fn refresh_mirror(&mut self) {
        let Some(settings) = self.settings.remote.clone() else {
            return;
        };
        if let Err(error) = self.mirror(&settings).await {
            self.log(&format!(
                "{APP}: remote: couldn't refresh the remote config: {}",
                self.describe(&error)
            ));
        }
    }
}
