//! Remote's requests and results: the contract's values to the engine's, and back.

use std::path::PathBuf;

use hotswap_core::model::{App, JobId};
use hotswap_core::paths::CLAUDE_PROGRAM;
use hotswap_core::remote::command::ClaudeCommand;
use hotswap_core::remote::moves::{HostSession, MoveOutcome, Selection};
use hotswap_core::remote::orchestrator::{Restart, RestartReason};
use hotswap_core::remote::setup::{RemoteAccount, RemoteSettings, SavedAccount, SetupRequest};
use hotswap_protocol::remote as api;
use hotswap_protocol::reply::Outcome;

use crate::answer::{RemoteAnswer, Removed};
use crate::engine::Engine;
use crate::ports::Ports;
use crate::remote::{FolderRemoval, HostAction, Moved, OrchestratorChange, OrchestratorState, Running, SetUp, Status};

pub(super) fn selection(selector: Option<api::SessionSelector>) -> Option<Selection> {
    selector.map(|selector| match selector {
        api::SessionSelector::All => Selection::All,
        api::SessionSelector::Named { name } => Selection::Named(name),
    })
}

pub(super) fn host_sessions(sessions: Vec<api::HostSession>) -> Vec<HostSession> {
    sessions
        .into_iter()
        .map(|session| HostSession {
            id: session.session_id.into(),
            name: session.name,
            folder: session.cwd.map(PathBuf::from),
        })
        .collect()
}

pub(super) fn setup_request(
    folder: Option<String>,
    mode: Option<String>,
    title: Option<String>,
    cwd: Option<String>,
) -> SetupRequest {
    SetupRequest {
        folder: folder.map(PathBuf::from),
        mode,
        title,
        client_folder: cwd.map(PathBuf::from),
    }
}

pub(super) fn command(command: &ClaudeCommand) -> api::ClaudeCommand {
    api::ClaudeCommand {
        program: CLAUDE_PROGRAM.to_owned(),
        args: command.args.clone(),
        cwd: command.folder.as_ref().map(|folder| folder.display().to_string()),
        set_env: command.set.iter().cloned().collect(),
        unset_env: command.unset.clone(),
    }
}

fn host_action(action: &HostAction) -> api::HostAction {
    match action {
        HostAction::Remote { command: run, message } => api::HostAction::Remote {
            command: command(run),
            message: message.clone(),
        },
        HostAction::Local { command: run } => api::HostAction::Local { command: command(run) },
    }
}

pub(super) fn restart_reason(reason: RestartReason) -> api::OrchestratorRestart {
    match reason {
        RestartReason::Gone => api::OrchestratorRestart::Gone,
        RestartReason::Offline => api::OrchestratorRestart::Offline,
        RestartReason::Slept => api::OrchestratorRestart::Slept,
        RestartReason::LimitReset => api::OrchestratorRestart::LimitReset,
    }
}

fn orchestrator_change(change: OrchestratorChange) -> api::OrchestratorChange {
    match change {
        OrchestratorChange::Started => api::OrchestratorChange::Started,
        OrchestratorChange::Restarted => api::OrchestratorChange::Restarted,
        OrchestratorChange::Running => api::OrchestratorChange::Running,
        OrchestratorChange::Stopped => api::OrchestratorChange::Stopped,
        OrchestratorChange::KeptRunning => api::OrchestratorChange::KeptRunning,
        OrchestratorChange::NotRunning => api::OrchestratorChange::NotRunning,
    }
}

fn folder_removal(removal: FolderRemoval) -> api::FolderRemoval {
    match removal {
        FolderRemoval::Deleted => api::FolderRemoval::Deleted,
        FolderRemoval::Kept => api::FolderRemoval::Kept,
    }
}

fn settings_view(settings: &RemoteSettings) -> api::RemoteSettingsView {
    api::RemoteSettingsView {
        folder: settings.folder.display().to_string(),
        mode: settings.mode.as_str().to_owned(),
        title: settings.title.clone(),
    }
}

pub(super) fn choice(account: &SavedAccount) -> api::AccountChoice {
    api::AccountChoice {
        name: Some(account.name.clone()),
        email: account.email.clone(),
        reserve: account.reserve,
    }
}

fn outcome(outcome: MoveOutcome) -> api::MoveOutcome {
    match outcome {
        MoveOutcome::Remote => api::MoveOutcome::Remote,
        MoveOutcome::Local => api::MoveOutcome::Local,
        MoveOutcome::Skipped(_) => api::MoveOutcome::Skipped,
        MoveOutcome::NotConnected => api::MoveOutcome::NotConnected,
        MoveOutcome::NotStarted | MoveOutcome::CouldNotRun => api::MoveOutcome::NotStarted,
        MoveOutcome::Host => api::MoveOutcome::Host,
    }
}

impl<P: Ports> Engine<P> {
    /// The remote account, with the name hotswap saved it under.
    pub(super) fn account_choice(&self, account: &RemoteAccount) -> api::AccountChoice {
        let saved = self.account_id(App::ClaudeCode, &account.key);
        api::AccountChoice {
            reserve: saved.is_some() && self.settings.is_reserve(App::ClaudeCode, &account.key),
            name: saved.map(|saved| saved.name),
            email: Some(account.email.clone()),
        }
    }

    fn remote_account_view(&self, account: &RemoteAccount) -> api::RemoteAccount {
        let saved = self.account_id(App::ClaudeCode, &account.key);
        api::RemoteAccount {
            email: account.email.clone(),
            reserve: saved.is_some() && self.settings.is_reserve(App::ClaudeCode, &account.key),
            saved,
        }
    }

    /// One session's result as the API gives it.
    pub(super) fn moved(&self, moved: &Moved) -> api::MovedSession {
        let message = match (&moved.new_in, moved.outcome) {
            (Some(_), MoveOutcome::Remote) => String::from("new remote session"),
            _ => moved.outcome.text(moved.id.as_str()),
        };
        api::MovedSession {
            session_id: moved.id.to_string(),
            name: moved.name.clone(),
            outcome: outcome(moved.outcome),
            message,
            link: moved.link.clone(),
            attach: moved
                .job
                .as_ref()
                .filter(|_| {
                    matches!(
                        moved.outcome,
                        MoveOutcome::Remote | MoveOutcome::Local | MoveOutcome::NotConnected
                    )
                })
                .map(|job| command(&self.attach_command(moved.to, job))),
            attached: moved.attached,
            host_action: moved.host_action.as_ref().map(host_action),
        }
    }

    pub(super) fn orchestrator_view(&self, state: &OrchestratorState) -> api::Orchestrator {
        let (state, link) = match state {
            OrchestratorState::Stopped => (api::OrchestratorState::Stopped, None),
            OrchestratorState::Connecting => (api::OrchestratorState::Connecting, None),
            OrchestratorState::Connected { link } => (api::OrchestratorState::Connected, Some(link.clone())),
        };
        api::Orchestrator {
            state,
            link,
            job_id: self.state.remote.orchestrator.job.as_ref().map(JobId::to_string),
            last_restart: self
                .orchestrator_last_restart()
                .map(|Restart { at, reason }| api::LastRestart {
                    at: at.into(),
                    reason: restart_reason(reason),
                }),
        }
    }

    fn running_view(&self, running: &Running) -> api::RunningSession {
        let file = &running.file;
        api::RunningSession {
            session_id: file.session_id.to_string(),
            name: file.name.clone(),
            cwd: file.cwd.as_ref().map(|cwd| cwd.display().to_string()),
            job_id: running.job().as_ref().map(JobId::to_string),
            connected: file.bridge_session_id.is_some(),
            link: file.bridge_session_id.as_deref().map(crate::remote::link),
            attach: running
                .job()
                .map(|job| command(&self.attach_command(running.config, &job))),
        }
    }

    /// The result for a remote answer.
    pub(super) fn remote_outcome(&self, answer: RemoteAnswer) -> Outcome {
        match answer {
            RemoteAnswer::Status(status) => Outcome::RemoteStatus {
                status: self.remote_status_view(&status),
            },
            RemoteAnswer::SetUp(set_up) => self.remote_set_up(set_up),
            RemoteAnswer::Moved {
                sessions,
                orchestrator_started,
            } => Outcome::RemoteMoved {
                sessions: sessions.iter().map(|moved| self.moved(moved)).collect(),
                orchestrator_started,
            },
            RemoteAnswer::MovedBack { sessions, orchestrator } => Outcome::RemoteMovedBack {
                sessions: sessions.iter().map(|moved| self.moved(moved)).collect(),
                orchestrator: orchestrator.map(orchestrator_change),
            },
            RemoteAnswer::Removed(removed) => Outcome::RemoteRemoved {
                removed: self.removed_view(&removed),
            },
            RemoteAnswer::Attach {
                session_id,
                name,
                command: run,
            } => Outcome::RemoteAttach {
                session_id: session_id.into(),
                name,
                command: command(&run),
            },
            RemoteAnswer::NothingQueued(message) => Outcome::NothingQueued { message },
        }
    }

    fn removed_view(&self, removed: &Removed) -> api::Removed {
        api::Removed {
            sessions: removed.sessions.iter().map(|moved| self.moved(moved)).collect(),
            orchestrator_stopped: removed.orchestrator_stopped,
            signed_out: removed.signed_out.as_ref().map(|account| self.account_choice(account)),
            folder: removed.folder.map(folder_removal),
        }
    }

    fn remote_status_view(&self, status: &Status) -> api::RemoteStatus {
        let state = if !status.set_up() {
            api::RemoteState::NotSetUp
        } else if status.orchestrator == OrchestratorState::Stopped {
            api::RemoteState::Stopped
        } else {
            api::RemoteState::Running
        };
        api::RemoteStatus {
            settings: status.settings.as_ref().map(settings_view),
            config: status.config.display().to_string(),
            account: status.account.as_ref().map(|account| self.remote_account_view(account)),
            state,
            orchestrator: self.orchestrator_view(&status.orchestrator),
            remote: status.remote.iter().map(|running| self.running_view(running)).collect(),
            local: status.local.iter().map(|running| self.running_view(running)).collect(),
        }
    }

    fn remote_set_up(&self, set_up: SetUp) -> Outcome {
        let orchestrator = set_up.orchestrator.map(|done| api::OrchestratorSetUp {
            change: orchestrator_change(done.change),
            new_conversation: done.new_conversation,
            orchestrator: self.orchestrator_view(&done.state),
        });
        Outcome::RemoteSetUp {
            settings: settings_view(&set_up.settings),
            mirror: api::Mirror {
                changed: set_up.changed,
                kept: set_up.kept,
            },
            account: set_up.account.as_ref().map(|account| self.remote_account_view(account)),
            sign_in: set_up.sign_in.as_ref().map(|(run, account)| api::RemoteSignIn {
                command: command(run),
                account: choice(account),
            }),
            orchestrator,
        }
    }
}
