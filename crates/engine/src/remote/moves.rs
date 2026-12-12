//! Making sessions remote or local, starting a new remote session, and telling a host how to move its own.
//!
//! A move runs as a task beside the loop: it stops processes, runs `claude`, and watches the status files
//! for up to a minute. The task owns whoever waits for it, so a client that goes away, such as one that ran
//! inside the session it moved, doesn't stop the move; the log and the subscribers still get the result.
//! The attaches for the moved sessions' terminals are queued before the task starts, since a terminal's
//! shell shows its prompt the moment the session's process exits.

use std::path::PathBuf;
use std::rc::Rc;

use hotswap_core::model::{JobId, SessionId};
use hotswap_core::paths::CLAUDE_PROGRAM;
use hotswap_core::refusal::RemoteRefusal;
use hotswap_core::remote::attach::{HOTSWAP, TerminalKey};
use hotswap_core::remote::command::{Config, job_from_output};
use hotswap_core::remote::moves::{self as rules, HostSession, MoveOutcome, MoveSkip, Moving, Selection};
use hotswap_core::remote::setup::{self as setup_rules, FolderProblem};
use hotswap_core::time::shift;
use jiff::SignedDuration;

use super::{APP, HostAction, INTERACTIVE, OrchestratorChange, Running, link, running};
use crate::answer::{Answer, RemoteAnswer};
use crate::api::Responder;
use crate::engine::{Engine, EngineError};
use crate::join::join_all;
use crate::notice::{MoveTrigger, Notice};
use crate::ports::{ClaudeCli, ClaudeSessions, Clock, Launch, PortError, Ports, Processes, RemoteConfig, Signal};
use crate::tasks::TaskDone;

/// One session's result of a move, or of starting a new remote session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Moved {
    pub(crate) id: SessionId,
    pub(crate) name: Option<String>,
    /// Where it was to go.
    pub(crate) to: Config,
    pub(crate) outcome: MoveOutcome,
    pub(crate) link: Option<String>,
    /// Its background job ID once it runs there, which its attach command names.
    pub(crate) job: Option<JobId>,
    /// Whether a terminal claimed the attach queued for it.
    pub(crate) attached: bool,
    pub(crate) host_action: Option<HostAction>,
    /// For a new session, the folder it started in.
    pub(crate) new_in: Option<PathBuf>,
}

impl Moved {
    /// `<label>: <result>`, for the log.
    pub(crate) fn line(&self) -> String {
        format!(
            "{}: {}",
            rules::label(self.id.as_str(), self.name.as_deref()),
            self.outcome.text(self.id.as_str())
        )
    }
}

/// Who waits for a move.
#[derive(Debug)]
pub(crate) enum Waiter {
    /// `remote.on`, and whether it started the orchestrator.
    On { responder: Responder, started: bool },
    /// `remote.off`; with `stop`, the orchestrator stops after, unless the request came from inside it.
    Off {
        responder: Responder,
        stop: bool,
        inside: bool,
    },
    /// `remote.new`.
    New(Responder),
    /// `remote.remove`, which goes on once every session is local.
    Remove(Responder),
    /// The remote account's limit; nobody waits.
    Limit,
}

/// What a move's task found.
pub(crate) struct MovesDone {
    waiter: Waiter,
    sessions: Vec<(Moved, Option<PortError>)>,
    hosts: Vec<Moved>,
}

/// A session to move, and what the move needs to know of it.
struct ToMove {
    running: Running,
    /// Its process as hotswap found it, which alone may get the move's signals.
    launch: Option<Launch>,
    flags: Vec<String>,
    /// Why it isn't moved, when that is known before anything stops.
    skip: Option<MoveSkip>,
    /// The `claude attach` processes showing a background session, each with how it started.
    clients: Vec<(u32, Option<Launch>)>,
}

impl<P: Ports> Engine<P> {
    /// `remote.on`: makes local sessions remote, starting the orchestrator first when it doesn't run.
    pub(crate) async fn remote_on(
        &mut self,
        selection: Option<Selection>,
        hosts: Vec<HostSession>,
        responder: Responder,
    ) {
        let plan = async {
            let (settings, _) = self.remote_ready().await?;
            let (change, _) = self.ensure_orchestrator(&settings).await?;
            let local: Vec<Running> = self
                .running(Config::Yours)
                .await?
                .into_iter()
                .filter(|running| running.file.kind == INTERACTIVE || running.is_background())
                .collect();
            let sessions = match &selection {
                Some(selection) => self.plan_moves(&local, selection, Config::Remote, false).await?,
                None => Vec::new(),
            };
            Ok::<_, EngineError>((sessions, change != OrchestratorChange::Running))
        };
        let (sessions, started) = match plan.await {
            Ok(plan) => plan,
            Err(error) => return self.answer(responder, Err(error)),
        };
        let hosts = self.host_moves(&hosts, Config::Remote).await;
        self.spawn_moves(Config::Remote, sessions, hosts, Waiter::On { responder, started });
    }

    /// `remote.off`, the remote account's limit, and `remote.remove`: makes remote sessions local.
    pub(crate) async fn remote_off(&mut self, selection: Option<Selection>, hosts: Vec<HostSession>, waiter: Waiter) {
        let force = matches!(waiter, Waiter::Limit);
        // `remote remove` also cleans up a remote config that never signed in.
        let removing = matches!(waiter, Waiter::Remove(_));
        let plan = async {
            if !removing {
                self.remote_ready().await?;
            }
            let remote = self.running(Config::Remote).await?;
            let orchestrator = self.orchestrator_session(&remote).map(|running| running.file.pid);
            let is_orchestrator = |running: &Running| Some(running.file.pid) == orchestrator;
            let Some(selection) = &selection else {
                return Ok(Vec::new());
            };
            let candidates: Vec<Running> = match selection {
                Selection::All => remote
                    .iter()
                    .filter(|running| running.is_background() && !is_orchestrator(running))
                    .cloned()
                    .collect(),
                Selection::Named(_) => remote
                    .iter()
                    .filter(|running| running.is_background())
                    .cloned()
                    .collect(),
            };
            if let Selection::Named(_) = selection {
                let named = select(&candidates, selection)?;
                if let Some(running) = named.first().map(|&at| &candidates[at])
                    && is_orchestrator(running)
                {
                    return Err(RemoteRefusal::OrchestratorSession {
                        session: rules::label(running.file.session_id.as_str(), running.file.name.as_deref()),
                    }
                    .into());
                }
            }
            self.plan_moves(&candidates, selection, Config::Yours, force).await
        };
        let sessions = match plan.await {
            Ok(sessions) => sessions,
            Err(error) => {
                return match waiter {
                    Waiter::On { responder, .. }
                    | Waiter::Off { responder, .. }
                    | Waiter::New(responder)
                    | Waiter::Remove(responder) => self.answer(responder, Err(error)),
                    Waiter::Limit => self.log(&format!(
                        "{APP}: remote: couldn't make the remote sessions local: {}",
                        self.describe(&error)
                    )),
                };
            }
        };
        let hosts = self.host_moves(&hosts, Config::Yours).await;
        self.spawn_moves(Config::Yours, sessions, hosts, waiter);
    }

    /// `remote.new`: starts a new remote session in a folder the remote config trusts.
    pub(crate) async fn remote_new(&mut self, folder: PathBuf, title: Option<String>, responder: Responder) {
        let plan = async {
            let (settings, _) = self.remote_ready().await?;
            let config = self.ports.remote_config();
            if !config.is_folder(&folder).await {
                return Err(RemoteRefusal::FolderRefused {
                    folder: folder.clone(),
                    why: FolderProblem::NotAFolder,
                }
                .into());
            }
            // The remote config takes its trusted folders from yours.
            self.mirror(&settings).await?;
            let remote = config
                .config()
                .await
                .map_err(EngineError::port("read the remote config"))?;
            if !setup_rules::trusted(&remote, &folder) {
                return Err(RemoteRefusal::FolderRefused {
                    folder: folder.clone(),
                    why: FolderProblem::Untrusted,
                }
                .into());
            }
            let title = title
                .filter(|title| !title.trim().is_empty())
                .or_else(|| folder.file_name().map(|name| name.to_string_lossy().into_owned()))
                .unwrap_or_else(|| folder.display().to_string());
            Ok::<_, EngineError>((settings.mode, title))
        };
        let (mode, title) = match plan.await {
            Ok(plan) => plan,
            Err(error) => return self.answer(responder, Err(error)),
        };
        let ports = Rc::clone(&self.ports);
        self.tasks.spawn(async move {
            let remote = ports.remote_config().folder();
            let command = rules::new_session_command(&remote, &folder, &title, mode);
            let mut failure = None;
            let (outcome, job, file) = match ports.claude_cli().run(&command).await {
                Err(error) => {
                    failure = Some(error);
                    (MoveOutcome::CouldNotRun, None, None)
                }
                Ok(printed) => {
                    let job = job_from_output(&printed);
                    let file = match &job {
                        Some(job) => started_within(&*ports, Config::Remote, Find::Job(job), true).await,
                        None => None,
                    };
                    let outcome = match &file {
                        Some(file) if file.bridge_session_id.is_some() => MoveOutcome::Remote,
                        Some(_) => MoveOutcome::NotConnected,
                        None => MoveOutcome::NotStarted,
                    };
                    (outcome, job, file)
                }
            };
            let moved = Moved {
                // Until its status file names it, the new session goes by its job ID.
                id: file.as_ref().map_or_else(
                    || SessionId::from(job.as_ref().map_or("", JobId::as_str)),
                    |file| file.session_id.clone(),
                ),
                name: Some(title),
                to: Config::Remote,
                outcome,
                link: file
                    .as_ref()
                    .and_then(|file| file.bridge_session_id.as_deref())
                    .map(link),
                job,
                attached: false,
                host_action: None,
                new_in: Some(folder),
            };
            TaskDone::Moves(Box::new(MovesDone {
                waiter: Waiter::New(responder),
                sessions: vec![(moved, failure)],
                hosts: Vec::new(),
            }))
        });
    }

    /// What a move needs of each session it names: how its process started, its flags, the terminals that
    /// show it, which get their attaches queued now, and whether it moves at all.
    async fn plan_moves(
        &mut self,
        candidates: &[Running],
        selection: &Selection,
        to: Config,
        force: bool,
    ) -> Result<Vec<ToMove>, EngineError> {
        let mut planned = Vec::new();
        for at in select(candidates, selection)? {
            let running = candidates[at].clone();
            let file = &running.file;
            let launch = self.launch_of(file.pid, &file.session_id, file.name.as_deref()).await;
            let has_conversation = match self.ports.remote_config().transcript(&file.session_id).await {
                Ok(transcript) => transcript.is_some(),
                Err(_) => true,
            };
            let skip = if file.status == "waiting" && !force {
                Some(MoveSkip::Waiting)
            } else if !has_conversation {
                Some(MoveSkip::NoConversation)
            } else {
                None
            };
            let flags = match running.job() {
                Some(job) if running.is_background() => {
                    match self.ports.claude_sessions().job(running.config, &job).await {
                        Ok(Some(record)) => rules::permission_flags(&record.respawn_flags),
                        _ => Vec::new(),
                    }
                }
                _ => launch
                    .as_ref()
                    .map(|launch| rules::permission_flags(launch.command_line.get(1..).unwrap_or_default()))
                    .unwrap_or_default(),
            };
            let mut clients = Vec::new();
            let mut terminals = Vec::new();
            if running.is_background() {
                for pid in self.attach_clients(&running).await {
                    clients.push((pid, self.launch_of(pid, &file.session_id, file.name.as_deref()).await));
                    terminals.extend(self.terminal_of(pid).await);
                }
            } else {
                terminals.extend(self.terminal_of(file.pid).await);
            }
            if skip.is_none() {
                for key in terminals {
                    self.queue_attach(key, &file.session_id);
                }
            }
            planned.push(ToMove {
                running,
                launch,
                flags,
                skip,
                clients,
            });
        }
        self.debug(|| {
            format!(
                "{APP}: remote: making {} sessions {}",
                planned.len(),
                if to == Config::Remote { "remote" } else { "local" }
            )
        });
        Ok(planned)
    }

    /// The `claude attach` processes that show a background session, by its job ID or its name.
    async fn attach_clients(&self, running: &Running) -> Vec<u32> {
        let mut names: Vec<String> = running.job().map(String::from).into_iter().collect();
        names.extend(running.file.name.clone());
        let mut pids = Vec::new();
        for name in names {
            let args = ["attach".to_owned(), name];
            if let Ok(found) = self.ports.processes().find(CLAUDE_PROGRAM, &args).await {
                pids.extend(found.into_iter().filter(|pid| !pids.contains(pid)).collect::<Vec<_>>());
            }
        }
        pids
    }

    /// The key of the terminal a process runs in.
    async fn terminal_of(&self, pid: u32) -> Option<TerminalKey> {
        let processes = self.ports.processes();
        let process = processes.info(pid).await.ok().flatten()?;
        let mut shell = process.parent;
        if cfg!(windows) {
            while let Some(parent) = shell
                && let Ok(Some(info)) = processes.info(parent).await
                && info.command == HOTSWAP
            {
                shell = info.parent;
            }
        }
        TerminalKey::of(process.tty.as_deref(), shell, cfg!(windows))
    }

    /// How a process was started, which alone may get the move's signals; `None` when it can't be read, and
    /// then it never gets one.
    async fn launch_of(&self, pid: u32, id: &SessionId, name: Option<&str>) -> Option<Launch> {
        match self.ports.processes().launch(pid).await {
            Ok(launch) => launch,
            Err(error) => {
                self.log(&format!(
                    "{APP}: remote: couldn't read how {}'s process started: {error}",
                    rules::label(id.as_str(), name)
                ));
                None
            }
        }
    }

    /// The commands a host runs itself for each of its sessions. A session made local is stopped already,
    /// so its transcript's Remote Control record is cleared now.
    async fn host_moves(&self, hosts: &[HostSession], to: Config) -> Vec<Moved> {
        let remote = self.ports.remote_config().folder();
        let mut moved = Vec::new();
        for host in hosts {
            let session = Moving {
                id: &host.id,
                name: host.name.as_deref(),
                folder: host.folder.as_deref(),
                flags: &[],
            };
            let command = rules::host_command(to, &remote, session);
            let action = match to {
                Config::Remote => HostAction::Remote {
                    command,
                    message: rules::CONTINUE_MESSAGE.to_owned(),
                },
                Config::Yours => {
                    if let Err(error) = clear_remote_control(&*self.ports, &host.id).await {
                        self.log(&format!(
                            "{APP}: remote: couldn't clear Remote Control for {}: {error}",
                            host.id
                        ));
                    }
                    HostAction::Local { command }
                }
            };
            moved.push(Moved {
                id: host.id.clone(),
                name: host.name.clone(),
                to,
                outcome: MoveOutcome::Host,
                link: None,
                job: None,
                attached: false,
                host_action: Some(action),
                new_in: None,
            });
        }
        moved
    }

    fn spawn_moves(&mut self, to: Config, sessions: Vec<ToMove>, hosts: Vec<Moved>, waiter: Waiter) {
        let ports = Rc::clone(&self.ports);
        self.tasks.spawn(async move {
            let results = join_all(sessions.iter().map(|session| move_one(&*ports, to, session))).await;
            TaskDone::Moves(Box::new(MovesDone {
                waiter,
                sessions: results,
                hosts,
            }))
        });
    }

    /// A move's task ended: hands each session's attach to its terminals, logs each session, tells the
    /// subscribers, and answers whoever waits.
    pub(crate) async fn moves_done(&mut self, done: MovesDone) {
        let MovesDone {
            waiter,
            sessions,
            hosts,
        } = done;
        let mut moved = Vec::new();
        for (mut session, failure) in sessions {
            if let Some(failure) = failure {
                self.log(&format!("{APP}: remote: moving {}: {failure}", session.id));
            }
            session.attached = self.attaches_moved(&session);
            self.log(&format!("{APP}: remote: {}", session.line()));
            moved.push(session);
        }
        moved.extend(hosts);
        match waiter {
            Waiter::On { responder, started } => {
                self.notify(Notice::RemoteMoved {
                    sessions: moved.clone(),
                });
                self.answer(
                    responder,
                    Ok::<_, EngineError>(Answer::from(RemoteAnswer::Moved {
                        sessions: moved,
                        orchestrator_started: started,
                    })),
                );
            }
            Waiter::New(responder) => {
                self.notify(Notice::RemoteMoved {
                    sessions: moved.clone(),
                });
                self.answer(
                    responder,
                    Ok::<_, EngineError>(Answer::from(RemoteAnswer::Moved {
                        sessions: moved,
                        orchestrator_started: false,
                    })),
                );
            }
            Waiter::Off {
                responder,
                stop,
                inside,
            } => {
                self.notify(Notice::RemoteMovedBack {
                    trigger: MoveTrigger::Command,
                    sessions: moved.clone(),
                });
                let orchestrator = if !stop {
                    None
                } else if inside {
                    Some(OrchestratorChange::KeptRunning)
                } else if self.stop_orchestrator(false).await {
                    Some(OrchestratorChange::Stopped)
                } else {
                    Some(OrchestratorChange::NotRunning)
                };
                self.answer(
                    responder,
                    Ok::<_, EngineError>(Answer::from(RemoteAnswer::MovedBack {
                        sessions: moved,
                        orchestrator,
                    })),
                );
            }
            Waiter::Remove(responder) => {
                self.notify(Notice::RemoteMovedBack {
                    trigger: MoveTrigger::Command,
                    sessions: moved.clone(),
                });
                self.remove_after_moves(moved, responder).await;
            }
            Waiter::Limit => self.notify(Notice::RemoteMovedBack {
                trigger: MoveTrigger::UsageLimit,
                sessions: moved,
            }),
        }
    }
}

/// The positions of the sessions a selection names among `sessions`.
fn select(sessions: &[Running], selection: &Selection) -> Result<Vec<usize>, RemoteRefusal> {
    let named: Vec<(&str, Option<&str>)> = sessions
        .iter()
        .map(|running| (running.file.session_id.as_str(), running.file.name.as_deref()))
        .collect();
    rules::select(&named, selection)
}

/// Appends the record that turns Remote Control off to a stopped session's transcript, when it has one.
async fn clear_remote_control<P: Ports>(ports: &P, id: &SessionId) -> Result<(), PortError> {
    let config = ports.remote_config();
    match config.transcript(id).await? {
        Some(path) => {
            config
                .append_to_transcript(&path, &rules::remote_control_off_record(id.as_str()))
                .await
        }
        None => Ok(()),
    }
}

/// Moves one session to `to`: what the ports say decides each step, by the rules in
/// `core::remote::moves`. Returns its result and the first port failure, for the log.
async fn move_one<P: Ports>(ports: &P, to: Config, session: &ToMove) -> (Moved, Option<PortError>) {
    let mut run = Run { ports, failure: None };
    let (outcome, file) = run.move_session(to, session).await;
    let id = session.running.file.session_id.clone();
    let moved = Moved {
        job: file
            .as_ref()
            .and_then(|file| file.job_id.clone())
            .or_else(|| outcome.succeeded().then(|| rules::job_of(&id))),
        link: file
            .as_ref()
            .and_then(|file| file.bridge_session_id.as_deref())
            .map(link),
        id,
        name: session.running.file.name.clone(),
        to,
        outcome,
        attached: false,
        host_action: None,
        new_in: None,
    };
    (moved, run.failure)
}

/// How a started session is found among the status files.
enum Find<'a> {
    Session(&'a SessionId),
    Job(&'a JobId),
}

/// The session's status file on `config` once its process runs, and on the remote config once it has a
/// connection too, within the start wait. A file that shows without a connection in time is still
/// returned, so the caller can tell a session that didn't connect from one that didn't start.
async fn started_within<P: Ports>(
    ports: &P,
    config: Config,
    find: Find<'_>,
    needs_connection: bool,
) -> Option<crate::ports::SessionFile> {
    let clock = ports.clock();
    let until = shift(clock.now(), rules::START_WAIT);
    let mut seen = None;
    loop {
        if let Ok(sessions) = running(ports, config).await {
            let found = sessions.into_iter().find(|running| match find {
                Find::Session(id) => &running.file.session_id == id,
                Find::Job(job) => running.job().as_ref() == Some(job),
            });
            if let Some(found) = found {
                if !needs_connection || found.file.bridge_session_id.is_some() {
                    return Some(found.file);
                }
                seen = Some(found.file);
            }
        }
        let now = clock.now();
        if now >= until {
            return seen;
        }
        clock.sleep_until(until.min(shift(now, rules::POLL))).await;
    }
}

/// Stops background job `job` of `config`, whose process was found on `pid`, as a move does. Returns whether
/// its process is gone: Claude Code starts a copy of a conversation that a running process still has open.
pub(crate) async fn stop_background<P: Ports>(
    ports: &P,
    config: Config,
    job: &JobId,
    pid: u32,
    found: Option<&Launch>,
) -> bool {
    let mut run = Run { ports, failure: None };
    run.stop_background(config, job, pid, found).await
}

/// One session's move.
struct Run<'a, P> {
    ports: &'a P,
    /// The first port failure, for the log.
    failure: Option<PortError>,
}

impl<P: Ports> Run<'_, P> {
    async fn move_session(&mut self, to: Config, session: &ToMove) -> (MoveOutcome, Option<crate::ports::SessionFile>) {
        if let Some(skip) = session.skip {
            return (MoveOutcome::Skipped(skip), None);
        }
        let file = &session.running.file;
        let from = session.running.config;
        let remote = self.ports.remote_config().folder();
        let cli = self.ports.claude_cli();
        let launch = session.launch.as_ref();
        if let Some(job) = session.running.job().filter(|_| session.running.is_background()) {
            // An attach client left running would start the stopped session again.
            for (pid, launch) in &session.clients {
                self.stop(*pid, launch.as_ref()).await;
            }
            if !self.stop_background(from, &job, file.pid, launch).await {
                return (MoveOutcome::Skipped(MoveSkip::DidNotStop), None);
            }
            // Its job record would bring its old Remote Control session back, and keeps flags from applying.
            cli.run(&rules::remove_job_command(from, &remote, &job)).await.ok();
        } else if !self.stop(file.pid, launch).await {
            return (MoveOutcome::Skipped(MoveSkip::DidNotStop), None);
        }
        if to == Config::Yours
            && let Err(error) = clear_remote_control(self.ports, &file.session_id).await
        {
            self.failed(error);
        }
        // A job record the target config kept from an earlier move would make the resume start a copy.
        // It fails when there is none, which is the usual case.
        cli.run(&rules::remove_job_command(
            to,
            &remote,
            &rules::job_of(&file.session_id),
        ))
        .await
        .ok();
        let moving = Moving {
            id: &file.session_id,
            name: file.name.as_deref(),
            folder: file.cwd.as_deref(),
            flags: &session.flags,
        };
        if let Err(error) = cli.run(&rules::resume_command(to, &remote, moving)).await {
            self.failed(error);
            return (MoveOutcome::CouldNotRun, None);
        }
        let needs_connection = to == Config::Remote;
        let started = started_within(self.ports, to, Find::Session(&file.session_id), needs_connection).await;
        let outcome = match (&started, to) {
            (None, _) => MoveOutcome::NotStarted,
            (Some(_), Config::Yours) => MoveOutcome::Local,
            (Some(found), Config::Remote) if found.bridge_session_id.is_some() => MoveOutcome::Remote,
            (Some(_), Config::Remote) => MoveOutcome::NotConnected,
        };
        (outcome, started)
    }

    /// Stops a background session with `claude stop`, then by signal when its process outlives that.
    async fn stop_background(&mut self, config: Config, job: &JobId, pid: u32, found: Option<&Launch>) -> bool {
        let remote = self.ports.remote_config().folder();
        if let Err(error) = self
            .ports
            .claude_cli()
            .run(&rules::stop_command(config, &remote, job))
            .await
        {
            self.failed(error);
        }
        self.gone_within(pid, found, rules::EXIT_WAIT).await || self.stop(pid, found).await
    }

    /// Stops the process found on `pid`: SIGTERM, then SIGKILL when it hasn't exited in time.
    async fn stop(&mut self, pid: u32, found: Option<&Launch>) -> bool {
        for signal in [Signal::Terminate, Signal::Kill] {
            match self.still_runs(pid, found).await {
                Some(true) => {}
                Some(false) => return true,
                None => return false,
            }
            if let Err(error) = self.ports.processes().signal(pid, signal).await {
                self.failed(error);
            }
            if self.gone_within(pid, found, rules::EXIT_WAIT).await {
                return true;
            }
        }
        false
    }

    /// Whether `pid` still runs the process found there: `Some(false)` once it has no process, or one that
    /// started otherwise, and `None` when that can't be told, such as when nothing was found to compare.
    async fn still_runs(&mut self, pid: u32, found: Option<&Launch>) -> Option<bool> {
        match self.ports.processes().launch(pid).await {
            Ok(None) => Some(false),
            Ok(Some(now)) => found.map(|found| *found == now),
            Err(error) => {
                self.failed(error);
                None
            }
        }
    }

    /// Whether the process found on `pid` is gone within `wait`.
    async fn gone_within(&mut self, pid: u32, found: Option<&Launch>, wait: SignedDuration) -> bool {
        let clock = self.ports.clock();
        let until = shift(clock.now(), wait);
        loop {
            if self.still_runs(pid, found).await == Some(false) {
                return true;
            }
            let now = clock.now();
            if now >= until {
                return false;
            }
            clock.sleep_until(until.min(shift(now, rules::POLL))).await;
        }
    }

    fn failed(&mut self, error: PortError) {
        self.failure.get_or_insert(error);
    }
}
