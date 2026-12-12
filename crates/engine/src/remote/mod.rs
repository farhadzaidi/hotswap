//! Remote: its status, setting it up, the orchestrator, making sessions remote or local, the attach queue,
//! the remote account's limit, and removing it all. Each part is a module of its own; this one holds what
//! they share: which sessions run where, and whether remote can act yet.

mod attach;
mod limit;
mod moves;
mod orchestrator;
mod remove;
mod setup;

use std::path::PathBuf;

use hotswap_core::model::{App, JobId};
use hotswap_core::paths::CLAUDE_PROGRAM;
use hotswap_core::refusal::RemoteRefusal;
use hotswap_core::remote::command::{ClaudeCommand, Config};
use hotswap_core::remote::moves as rules;
use hotswap_core::remote::orchestrator::{self as orchestrator_rules, Restart};
use hotswap_core::remote::setup::{self as setup_rules, RemoteAccount, RemoteSettings};

pub(crate) use self::attach::Attaches;
pub(crate) use self::moves::{Moved, MovesDone, Waiter};
pub(crate) use self::orchestrator::{OrchestratorChange, OrchestratorState, Restarted};
pub(crate) use self::remove::{FolderRemoval, RemoveDone};
pub(crate) use self::setup::{AccountRequest, SetUp};
use crate::engine::{Engine, EngineError};
use crate::join::join_all;
use crate::ports::{ClaudeSessions, Ports, Processes, RemoteConfig, SessionFile};

const APP: App = App::ClaudeCode;

/// The kind a session status file gives a session started in a terminal.
const INTERACTIVE: &str = "interactive";

/// How many parents up the inside-the-orchestrator check looks: a command runs a few processes below the
/// session, through its shell tool.
const ANCESTORS: usize = 64;

/// A running session, where it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Running {
    pub(crate) file: SessionFile,
    pub(crate) config: Config,
}

impl Running {
    /// Its background job ID: the status file's, or else the start of its ID, which Claude Code uses.
    pub(crate) fn job(&self) -> Option<JobId> {
        self.file
            .job_id
            .clone()
            .or_else(|| self.is_background().then(|| rules::job_of(&self.file.session_id)))
    }

    pub(crate) fn is_background(&self) -> bool {
        self.file.kind == "bg" || self.file.job_id.is_some()
    }
}

/// Remote as it stands.
pub(crate) struct Status {
    pub(crate) settings: Option<RemoteSettings>,
    pub(crate) config: PathBuf,
    pub(crate) account: Option<RemoteAccount>,
    pub(crate) orchestrator: OrchestratorState,
    pub(crate) remote: Vec<Running>,
    pub(crate) local: Vec<Running>,
}

impl Status {
    /// Whether remote is set up: settings kept, and the remote config signed in.
    pub(crate) fn set_up(&self) -> bool {
        self.settings.is_some() && self.account.is_some()
    }
}

/// What a host does itself for one of its sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostAction {
    Remote { command: ClaudeCommand, message: String },
    Local { command: ClaudeCommand },
}

impl<P: Ports> Engine<P> {
    /// The remote settings and the remote account, or why remote can't act yet.
    pub(crate) async fn remote_ready(&self) -> Result<(RemoteSettings, RemoteAccount), EngineError> {
        let Some(settings) = self.settings.remote.clone() else {
            return Err(RemoteRefusal::NotSetUp { needs_sign_in: false }.into());
        };
        let account = self
            .remote_account()
            .await?
            .ok_or(RemoteRefusal::NotSetUp { needs_sign_in: true })?;
        Ok((settings, account))
    }

    pub(crate) async fn remote_account(&self) -> Result<Option<RemoteAccount>, EngineError> {
        let config = self
            .ports
            .remote_config()
            .config()
            .await
            .map_err(EngineError::port("read the remote config"))?;
        Ok(setup_rules::remote_account(&config))
    }

    /// `remote.status`: whether remote runs, the orchestrator, and the remote and local sessions.
    pub(crate) async fn remote_status(&mut self) -> Result<Status, EngineError> {
        let remote = self.running(Config::Remote).await?;
        let orchestrator = self.orchestrator_state(&remote);
        let job = self.state.remote.orchestrator.job.clone();
        let remote = remote
            .into_iter()
            .filter(|running| running.is_background() && (job.is_none() || running.job() != job))
            .collect();
        let local = self
            .running(Config::Yours)
            .await?
            .into_iter()
            .filter(|running| running.file.kind == INTERACTIVE || running.is_background())
            .collect();
        Ok(Status {
            settings: self.settings.remote.clone(),
            config: self.ports.remote_config().folder(),
            account: self.remote_account().await?,
            orchestrator,
            remote,
            local,
        })
    }

    /// The sessions of a config whose process still runs as `claude`. A status file left behind names a
    /// process that is gone, or one that took its pid since.
    pub(crate) async fn running(&self, config: Config) -> Result<Vec<Running>, EngineError> {
        running(&*self.ports, config)
            .await
            .map_err(EngineError::port("read Claude Code's sessions"))
    }

    /// Whether the process `caller` runs inside the orchestrator: the orchestrator's process is among its
    /// parents.
    pub(crate) async fn inside_orchestrator(&self, caller: Option<u32>) -> bool {
        let Some(mut pid) = caller else {
            return false;
        };
        let Ok(remote) = self.running(Config::Remote).await else {
            return false;
        };
        let Some(orchestrator) = self.orchestrator_session(&remote) else {
            return false;
        };
        for _ in 0..ANCESTORS {
            if pid == orchestrator.file.pid {
                return true;
            }
            match self.ports.processes().info(pid).await {
                Ok(Some(process)) => match process.parent {
                    Some(parent) if parent != pid => pid = parent,
                    _ => return false,
                },
                _ => return false,
            }
        }
        false
    }

    /// The orchestrator among the remote config's running sessions, by its job ID.
    pub(crate) fn orchestrator_session<'a>(&self, remote: &'a [Running]) -> Option<&'a Running> {
        let job = self.state.remote.orchestrator.job.as_ref()?;
        remote.iter().find(|running| running.job().as_ref() == Some(job))
    }

    /// The command that shows a background session in a terminal.
    pub(crate) fn attach_command(&self, config: Config, job: &JobId) -> ClaudeCommand {
        rules::attach_command(config, &self.ports.remote_config().folder(), job)
    }

    /// The orchestrator's last restart, for the status.
    pub(crate) fn orchestrator_last_restart(&self) -> Option<Restart> {
        self.state.remote.orchestrator.last_restart
    }
}

/// The sessions of a config whose process still runs as `claude`, for the engine and the tasks beside it.
pub(crate) async fn running<P: Ports>(ports: &P, config: Config) -> Result<Vec<Running>, crate::ports::PortError> {
    let files = ports.claude_sessions().list(config).await?;
    let processes = join_all(files.iter().map(|file| ports.processes().info(file.pid))).await;
    Ok(files
        .into_iter()
        .zip(processes)
        .filter(|(_, process)| matches!(process, Ok(Some(process)) if process.command == CLAUDE_PROGRAM))
        .map(|(file, _)| Running { file, config })
        .collect())
}

/// The orchestrator's link in the Claude app.
pub(crate) fn link(connection: &str) -> String {
    orchestrator_rules::link(connection)
}
