//! The orchestrator: starting it, stopping it, its minute check, and the check of Claude Code's own
//! background processes, which its sessions die without. The rules are `core::remote::orchestrator`'s.

use std::rc::Rc;

use hotswap_core::model::{JobId, SessionId};
use hotswap_core::paths::CLAUDE_PROGRAM;
use hotswap_core::remote::command::{ClaudeCommand, Config, job_from_output};
use hotswap_core::remote::moves as move_rules;
use hotswap_core::remote::orchestrator::{
    self as rules, Activity, BACKGROUND_PROCESS_CHECK_EVERY, CHECK_EVERY, Conversation, OrchestratorRecord, Plan,
    RestartReason, Seen,
};
use hotswap_core::remote::setup::RemoteSettings;
use hotswap_core::time::shift;

use super::{APP, Running, link, moves};
use crate::engine::{Engine, EngineError};
use crate::notice::Notice;
use crate::ports::{ClaudeCli, ClaudeSessions, Launch, PortError, Ports, Processes, RemoteConfig};
use crate::tasks::TaskDone;
use crate::timers::Timer;

/// The orchestrator as `remote` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OrchestratorState {
    Stopped,
    Connecting,
    Connected { link: String },
}

/// What a request did to the orchestrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OrchestratorChange {
    /// It wasn't running, and starts now.
    Started,
    /// It ran, and restarts with new settings.
    Restarted,
    /// It runs as it was.
    Running,
    /// `remote.off` stopped it.
    Stopped,
    /// `remote.off` came from inside it, so it keeps running.
    KeptRunning,
    /// It wasn't running.
    NotRunning,
}

/// What a restart's task found.
pub(crate) struct Restarted {
    reason: RestartReason,
    /// The job it stopped, which a resume that printed none keeps.
    job: Option<JobId>,
    /// What the resume printed.
    result: Result<String, PortError>,
}

impl<P: Ports> Engine<P> {
    /// The orchestrator's state, from the remote config's running sessions.
    pub(crate) fn orchestrator_state(&self, remote: &[Running]) -> OrchestratorState {
        if !self.state.remote.orchestrator.wanted {
            return OrchestratorState::Stopped;
        }
        match self
            .orchestrator_session(remote)
            .and_then(|running| running.file.bridge_session_id.as_deref())
        {
            Some(connection) => OrchestratorState::Connected { link: link(connection) },
            None => OrchestratorState::Connecting,
        }
    }

    /// Brings the orchestrator up to what the settings say: a new conversation for a new folder or job, new
    /// flags for a new mode or title, or a wake when it doesn't run. Returns what it did, and whether it
    /// started a new conversation.
    pub(crate) async fn ensure_orchestrator(
        &mut self,
        settings: &RemoteSettings,
    ) -> Result<(OrchestratorChange, bool), EngineError> {
        let remote = self.running(Config::Remote).await?;
        let runs = self.orchestrator_session(&remote).is_some();
        let record = self.state.remote.orchestrator.clone();
        let change = match rules::plan(&record, settings) {
            Plan::New => {
                self.retire_orchestrator(runs).await;
                self.start_orchestrator(settings).await?;
                return Ok((
                    if runs {
                        OrchestratorChange::Restarted
                    } else {
                        OrchestratorChange::Started
                    },
                    true,
                ));
            }
            Plan::Reflag => {
                self.reflag_orchestrator(settings, runs).await?;
                if runs {
                    OrchestratorChange::Restarted
                } else {
                    OrchestratorChange::Started
                }
            }
            Plan::Keep if runs || self.remote.restarting => OrchestratorChange::Running,
            Plan::Keep => {
                let id = self
                    .orchestrator_id()
                    .await
                    .ok_or_else(|| EngineError::missing("find the orchestrator's conversation"))?;
                self.run_claude(
                    Config::Remote,
                    rules::wake_args(&id, rules::RESTART_MESSAGE),
                    Some(settings.folder.clone()),
                )
                .await
                .map_err(EngineError::port("start the orchestrator"))?;
                self.log(&format!(
                    "{APP}: remote: started the orchestrator \"{}\" again",
                    settings.title
                ));
                self.orchestrator_started(record.job.clone(), Some(id), settings);
                OrchestratorChange::Started
            }
        };
        self.state.remote.orchestrator.wanted = true;
        self.arm_remote_checks();
        Ok((change, false))
    }

    /// Starts a new conversation, and records its job ID from what `claude` printed.
    async fn start_orchestrator(&mut self, settings: &RemoteSettings) -> Result<(), EngineError> {
        let printed = self
            .run_claude(
                Config::Remote,
                rules::start_args(settings),
                Some(settings.folder.clone()),
            )
            .await
            .map_err(EngineError::port("start the orchestrator"))?;
        let job = job_from_output(&printed)
            .ok_or_else(|| EngineError::port("start the orchestrator")(PortError::new("claude printed no job ID")))?;
        let id = match self.ports.claude_sessions().job(Config::Remote, &job).await {
            Ok(record) => record.map(|record| record.session_id),
            Err(_) => None,
        };
        self.log(&format!(
            "{APP}: remote: started the orchestrator \"{}\" in {} as job {job}, on a new conversation",
            settings.title,
            settings.folder.display()
        ));
        self.orchestrator_started(Some(job), id, settings);
        Ok(())
    }

    /// Stops the orchestrator, removes its job record, and resumes the same conversation with the new mode
    /// and title. Without a job record, Claude Code keeps the session's ID for flags too. `claude stop` ends
    /// a session within about a second, so the wait for its exit is short.
    async fn reflag_orchestrator(&mut self, settings: &RemoteSettings, runs: bool) -> Result<(), EngineError> {
        let (Some(id), Some(job)) = (self.orchestrator_id().await, self.state.remote.orchestrator.job.clone()) else {
            self.retire_orchestrator(runs).await;
            return self.start_orchestrator(settings).await;
        };
        if let Some((pid, launch)) = self.orchestrator_process().await
            && !moves::stop_background(&*self.ports, Config::Remote, &job, pid, launch.as_ref()).await
        {
            return Err(EngineError::port("stop the orchestrator")(PortError::new(
                "its process didn't exit",
            )));
        }
        let remote = self.ports.remote_config().folder();
        self.quietly(
            self.ports
                .claude_cli()
                .run(&move_rules::remove_job_command(Config::Remote, &remote, &job))
                .await,
        );
        let printed = self
            .run_claude(
                Config::Remote,
                rules::reflag_args(&id, settings, rules::RESTART_MESSAGE),
                Some(settings.folder.clone()),
            )
            .await
            .map_err(EngineError::port("restart the orchestrator"))?;
        self.log(&format!(
            "{APP}: remote: restarted the orchestrator \"{}\" in {} mode",
            settings.title, settings.mode
        ));
        let job = job_from_output(&printed).unwrap_or(job);
        self.orchestrator_started(Some(job), Some(id), settings);
        Ok(())
    }

    /// The orchestrator's process and how it was started, while it runs.
    async fn orchestrator_process(&self) -> Option<(u32, Option<Launch>)> {
        let remote = self.running(Config::Remote).await.ok()?;
        let pid = self.orchestrator_session(&remote)?.file.pid;
        Some((pid, self.ports.processes().launch(pid).await.ok().flatten()))
    }

    /// Stops the conversation the record keeps, which a new one replaces, and removes its job record; the
    /// conversation itself stays.
    async fn retire_orchestrator(&mut self, runs: bool) {
        let Some(job) = self.state.remote.orchestrator.job.clone() else {
            return;
        };
        let remote = self.ports.remote_config().folder();
        let cli = self.ports.claude_cli();
        if runs {
            self.quietly(cli.run(&move_rules::stop_command(Config::Remote, &remote, &job)).await);
        }
        self.quietly(
            cli.run(&move_rules::remove_job_command(Config::Remote, &remote, &job))
                .await,
        );
        self.state.remote.orchestrator = OrchestratorRecord::default();
    }

    fn orchestrator_started(&mut self, job: Option<JobId>, id: Option<SessionId>, settings: &RemoteSettings) {
        let now = self.now();
        self.state.remote.orchestrator =
            self.state
                .remote
                .orchestrator
                .started(now, job, id, Conversation::of(settings));
        self.arm_remote_checks();
        self.notify(Notice::OrchestratorChanged {
            state: OrchestratorState::Connecting,
            restart: None,
        });
    }

    /// The orchestrator's conversation: as recorded, or as its job record says.
    async fn orchestrator_id(&self) -> Option<SessionId> {
        let record = &self.state.remote.orchestrator;
        if let Some(id) = &record.session_id {
            return Some(id.clone());
        }
        let job = record.job.as_ref()?;
        self.ports
            .claude_sessions()
            .job(Config::Remote, job)
            .await
            .ok()
            .flatten()
            .map(|record| record.session_id)
    }

    /// Stops the orchestrator and its checks. With `forget`, also removes its job record and forgets its
    /// conversation, as `remote remove` does; otherwise a later start wakes the same conversation.
    pub(crate) async fn stop_orchestrator(&mut self, forget: bool) -> bool {
        let remote = self.running(Config::Remote).await.unwrap_or_default();
        let runs = self.orchestrator_session(&remote).is_some();
        let folder = self.ports.remote_config().folder();
        let cli = self.ports.claude_cli();
        if let Some(job) = self.state.remote.orchestrator.job.clone() {
            if runs {
                self.quietly(cli.run(&move_rules::stop_command(Config::Remote, &folder, &job)).await);
            }
            if forget {
                self.quietly(
                    cli.run(&move_rules::remove_job_command(Config::Remote, &folder, &job))
                        .await,
                );
            }
        }
        let was_wanted = self.state.remote.orchestrator.wanted;
        self.state.remote.orchestrator = if forget {
            OrchestratorRecord::default()
        } else {
            self.state.remote.orchestrator.stopped()
        };
        self.timers
            .take(|timer| matches!(timer, Timer::OrchestratorCheck | Timer::ClaudeProcessesCheck));
        if was_wanted {
            self.log(&format!("{APP}: remote: stopped the orchestrator"));
            self.notify(Notice::OrchestratorChanged {
                state: OrchestratorState::Stopped,
                restart: None,
            });
        }
        runs
    }

    /// Sets the orchestrator's minute check and the check of Claude Code's background processes, while the
    /// orchestrator should run and none is set.
    pub(crate) fn arm_remote_checks(&mut self) {
        if !self.state.remote.orchestrator.wanted {
            return;
        }
        let now = self.now();
        if !self.timers.any(|timer| matches!(timer, Timer::OrchestratorCheck)) {
            self.timers.add(shift(now, CHECK_EVERY), Timer::OrchestratorCheck);
        }
        if !self.timers.any(|timer| matches!(timer, Timer::ClaudeProcessesCheck)) {
            self.timers
                .add(shift(now, BACKGROUND_PROCESS_CHECK_EVERY), Timer::ClaudeProcessesCheck);
        }
    }

    /// The minute check: read the orchestrator's session, decide by the rules, and restart it when they say.
    pub(crate) async fn check_orchestrator(&mut self) {
        if !self.state.remote.orchestrator.wanted {
            return;
        }
        let now = self.now();
        if !self.timers.any(|timer| matches!(timer, Timer::OrchestratorCheck)) {
            self.timers.add(shift(now, CHECK_EVERY), Timer::OrchestratorCheck);
        }
        // The restart under way decides what comes next; a check now would see the old process go.
        if self.remote.restarting {
            return;
        }
        let remote = match self.running(Config::Remote).await {
            Ok(remote) => remote,
            Err(error) => {
                return self.log(&format!(
                    "{APP}: remote: couldn't check the orchestrator: {}",
                    self.describe(&error)
                ));
            }
        };
        let session = self.orchestrator_session(&remote).cloned();
        if let Some(session) = &session {
            // A conversation `/clear` replaced keeps the job; its restarts resume the new one.
            self.state.remote.orchestrator.session_id = Some(session.file.session_id.clone());
        }
        let seen = session.as_ref().map(|session| Seen {
            activity: Activity::of(&session.file.status),
            connection: session.file.bridge_session_id.as_deref(),
        });
        let before = self.state.remote.orchestrator.connection.clone();
        let (record, restart) = rules::check(&self.state.remote.orchestrator, seen, now);
        self.state.remote.orchestrator = record;
        let after = self.state.remote.orchestrator.connection.clone();
        if after != before {
            if let Some(connection) = &after {
                self.log(&format!(
                    "{APP}: remote: the orchestrator is connected ({})",
                    link(connection)
                ));
            }
            self.notify(Notice::OrchestratorChanged {
                state: after.as_deref().map_or(OrchestratorState::Connecting, |connection| {
                    OrchestratorState::Connected { link: link(connection) }
                }),
                restart: None,
            });
        }
        if let Some(reason) = restart {
            self.restart_orchestrator(reason).await;
        } else if let Some(due) = rules::restart_due(&self.state.remote.orchestrator).filter(|&due| due > now)
            && !self
                .timers
                .any_by(due, |timer| matches!(timer, Timer::OrchestratorCheck))
        {
            // A run that ended waits only its backoff, not the next minute check.
            self.timers.add(due, Timer::OrchestratorCheck);
        }
    }

    /// Restarts the orchestrator in a task: stopping it can take 20 seconds.
    async fn restart_orchestrator(&mut self, reason: RestartReason) {
        let Some(id) = self.orchestrator_id().await else {
            return self.log(&format!(
                "{APP}: remote: couldn't restart the orchestrator: its conversation is unknown"
            ));
        };
        let Some(settings) = self.settings.remote.clone() else {
            return;
        };
        self.log(&format!("{APP}: remote: restarting the orchestrator: {}", reason.why()));
        self.remote.restarting = true;
        let ports = Rc::clone(&self.ports);
        let job = self.state.remote.orchestrator.job.clone();
        let process = if reason.stops_first() {
            self.orchestrator_process().await
        } else {
            None
        };
        self.tasks.spawn(async move {
            // The process is found by its job, so a process comes with one.
            if let (Some((pid, launch)), Some(stopping)) = (process, &job)
                && !moves::stop_background(&*ports, Config::Remote, stopping, pid, launch.as_ref()).await
            {
                let result = Err(PortError::new("its process didn't exit"));
                return TaskDone::Restarted(Box::new(Restarted { reason, job, result }));
            }
            let remote = ports.remote_config().folder();
            let command = ClaudeCommand::on(
                Config::Remote,
                &remote,
                rules::wake_args(&id, reason.message()),
                Some(settings.folder.clone()),
            );
            let result = ports.claude_cli().run(&command).await;
            TaskDone::Restarted(Box::new(Restarted { reason, job, result }))
        });
    }

    /// A restart's task ended. A `remote off` or `remote remove` meanwhile stops what it started.
    pub(crate) async fn orchestrator_restarted(&mut self, done: Restarted) {
        self.remote.restarting = false;
        let Restarted { reason, job, result } = done;
        let printed = match result {
            Ok(printed) => printed,
            Err(error) => return self.log(&format!("{APP}: remote: couldn't restart the orchestrator: {error}")),
        };
        let job = job_from_output(&printed).or(job);
        if !self.state.remote.orchestrator.wanted {
            let Some(job) = job else {
                return;
            };
            let remote = self.ports.remote_config().folder();
            let stop = move_rules::stop_command(Config::Remote, &remote, &job);
            return self.quietly(self.ports.claude_cli().run(&stop).await);
        }
        let now = self.now();
        self.state.remote.orchestrator = self.state.remote.orchestrator.restarted(now, job);
        self.notify(Notice::OrchestratorChanged {
            state: OrchestratorState::Connecting,
            restart: Some(reason),
        });
    }

    /// Every 15 seconds while the orchestrator should run: a config whose background sessions run while its
    /// background process is gone gets a `claude` command, which starts that process again before the
    /// sessions die with it.
    pub(crate) async fn check_claude_processes(&mut self) {
        if !self.state.remote.orchestrator.wanted {
            return;
        }
        let now = self.now();
        self.timers
            .add(shift(now, BACKGROUND_PROCESS_CHECK_EVERY), Timer::ClaudeProcessesCheck);
        for config in [Config::Remote, Config::Yours] {
            let Ok(sessions) = self.running(config).await else {
                continue;
            };
            if !sessions.iter().any(Running::is_background) {
                continue;
            }
            let alive = match self.ports.claude_sessions().background_process(config).await {
                Ok(Some(pid)) => matches!(
                    self.ports.processes().info(pid).await,
                    Ok(Some(process)) if process.command == CLAUDE_PROGRAM
                ),
                Ok(None) => false,
                // A file that can't be read says nothing; the next check looks again.
                Err(_) => true,
            };
            if alive {
                continue;
            }
            let which = match config {
                Config::Remote => "the remote config",
                Config::Yours => "your config",
            };
            let folder = self.ports.remote_config().folder();
            match self
                .ports
                .claude_cli()
                .run(&move_rules::agents_command(config, &folder))
                .await
            {
                Ok(_) => self.log(&format!(
                    "{APP}: remote: Claude Code's background process for {which} was gone while its sessions ran; \
                     started it again"
                )),
                Err(error) => self.log(&format!(
                    "{APP}: remote: couldn't start Claude Code's background process for {which} again: {error}"
                )),
            }
        }
    }

    /// Runs `claude` on a config with the cleared environment, and returns what it printed.
    pub(crate) async fn run_claude(
        &self,
        config: Config,
        args: Vec<String>,
        folder: Option<std::path::PathBuf>,
    ) -> Result<String, PortError> {
        let command = ClaudeCommand::on(config, &self.ports.remote_config().folder(), args, folder);
        self.ports.claude_cli().run(&command).await
    }

    /// Logs a failure that changes nothing, such as removing a job record that was already gone.
    pub(crate) fn quietly<T>(&self, result: Result<T, PortError>) {
        if let Err(error) = result {
            self.debug(|| format!("{APP}: remote: {error}"));
        }
    }
}
