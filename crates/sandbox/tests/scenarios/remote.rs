//! Remote: setting it up on a saved account, the orchestrator and its checks, making sessions remote and
//! local as Claude Code background sessions, the attach queue, the remote account's limit, removing it all,
//! and what a host is told to do itself.
// A setup step that fails should fail its test.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use hotswap_core::model::{App, Service};
use hotswap_core::remote::command::{ClaudeCommand, Config};
use hotswap_core::remote::orchestrator::{FIRST_MESSAGE, JOB, LIMIT_MESSAGE, RESTART_MESSAGE};
use hotswap_engine::ports::{ProcessInfo, SessionFile, Signal};
use hotswap_protocol::error::{ErrorCode, ErrorDetails, FolderProblem};
use hotswap_protocol::event::Event;
use hotswap_protocol::remote::{
    FolderRemoval, HostAction, HostSession, MoveOutcome, MoveTrigger, MovedSession, OrchestratorChange,
    OrchestratorState, RemoteState, RemoteStatus, SessionSelector,
};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::{AccountRef, Request};
use hotswap_protocol::session::DoneReason;
use hotswap_sandbox::{Action, REMOTE_CONFIG, Reply, Resumed, Scenario, stop_failure};
use serde_json::json;

use crate::secs;

const CODE: App = App::ClaudeCode;
const TITLE: &str = "Remote orchestrator";
/// The parent of every session process the tests start, the shell of its terminal.
const SHELL: u32 = 77;

fn id(pid: u32) -> String {
    format!("{pid:08}-0000-4000-8000-000000000000")
}

fn job(pid: u32) -> String {
    format!("{pid:08}")
}

fn setup_request(account: Option<&str>, confirm: bool, after_sign_in: bool) -> Request {
    Request::RemoteSetup {
        account: account.map(str::to_owned),
        folder: None,
        mode: None,
        title: None,
        cwd: Some("/src/hub".into()),
        confirm_unreserved: confirm,
        after_sign_in,
    }
}

/// You trust `/src`, the folders a test starts sessions in exist, and the remote config is signed in to
/// `handle` when there is one.
fn your_setup(s: &Scenario, signed_in: Option<&str>) {
    s.world.remote(|remote| {
        remote.your_config = json!({"projects": {"/src": {"hasTrustDialogAccepted": true}}});
        remote.your_settings = json!({"permissions": {"defaultMode": "acceptEdits"}});
        remote.folders.insert(PathBuf::from("/src/new"));
        remote.folders.insert(PathBuf::from("/elsewhere"));
    });
    if let Some(handle) = signed_in {
        signs_in_as(s, handle);
    }
}

/// The remote config signs in to `handle`, as `claude auth login` does.
fn signs_in_as(s: &Scenario, handle: &str) {
    s.world.remote(|remote| {
        let account = json!({
            "accountUuid": format!("uuid-{handle}"), "organizationUuid": format!("org-{handle}"),
            "emailAddress": format!("{handle}@example.com")
        });
        if let Some(config) = remote.config.as_object_mut() {
            config.insert("oauthAccount".into(), account);
        } else {
            remote.config = json!({"oauthAccount": account});
        }
    });
}

fn reserve(handle: &str) -> Request {
    Request::AccountsSetReserve {
        app: hotswap_protocol::accounts::App::ClaudeCode,
        account: AccountRef::Name(handle.into()),
        on: true,
        environment: None,
    }
}

/// Remote set up in `/src/hub` on the reserve account `phone`, with the orchestrator started.
async fn set_up() -> Scenario {
    let mut s = Scenario::with_accounts(CODE, &["work", "phone"]).await;
    s.request(reserve("phone")).await.unwrap();
    your_setup(&s, Some("phone"));
    s.request(setup_request(Some("phone"), false, false)).await.unwrap();
    s
}

/// A local interactive session, in a terminal whose shell is `SHELL`, with a conversation and a command
/// line.
fn local_session(s: &Scenario, pid: u32, status: &str) {
    s.world.add_session(SessionFile {
        pid,
        session_id: id(pid).into(),
        name: Some(format!("task {pid}")),
        kind: String::from("interactive"),
        status: status.into(),
        bridge_session_id: None,
        cwd: Some(PathBuf::from(format!("/src/app{pid}"))),
        job_id: None,
    });
    s.world.add_process(
        pid,
        ProcessInfo {
            command: String::from("claude"),
            tty: Some(format!("/dev/ttys{pid:03}")),
            parent: Some(SHELL),
        },
        [],
    );
    s.world
        .set_command_line(pid, &["claude", "--permission-mode", "plan", "--model", "opus"]);
    s.world.remote(|remote| {
        remote.transcripts.insert(id(pid), Vec::new());
    });
}

/// The key the session `pid`'s terminal goes by.
fn terminal_of(pid: u32) -> String {
    if cfg!(windows) {
        format!("pid-{SHELL}")
    } else {
        format!("ttys{pid:03}")
    }
}

fn markers(s: &Scenario) -> Vec<String> {
    s.world.read_remote(|remote| remote.markers.iter().cloned().collect())
}

fn ran_claude(s: &Scenario) -> Vec<ClaudeCommand> {
    s.world
        .actions()
        .into_iter()
        .filter_map(|action| match action {
            Action::RanClaude(command) => Some(command),
            _ => None,
        })
        .collect()
}

fn ran(s: &Scenario, args: &[&str]) -> bool {
    ran_claude(s).iter().any(|command| command.args == args)
}

fn signals(s: &Scenario) -> Vec<(u32, Signal)> {
    s.world
        .actions()
        .into_iter()
        .filter_map(|action| match action {
            Action::Signaled { pid, signal } => Some((pid, signal)),
            _ => None,
        })
        .collect()
}

fn sessions(reply: &Reply) -> Vec<MovedSession> {
    match reply {
        Ok(Outcome::RemoteMoved { sessions, .. } | Outcome::RemoteMovedBack { sessions, .. }) => sessions.clone(),
        other => panic!("expected a move, got {other:?}"),
    }
}

fn on(name: &str) -> Request {
    Request::RemoteOn {
        sessions: Some(selector(name)),
        host_sessions: Vec::new(),
    }
}

fn off(name: Option<&str>) -> Request {
    Request::RemoteOff {
        sessions: Some(name.map_or(SessionSelector::All, selector)),
        host_sessions: Vec::new(),
        stop: name.is_none(),
        caller_pid: None,
    }
}

fn selector(name: &str) -> SessionSelector {
    match name {
        "all" => SessionSelector::All,
        _ => SessionSelector::Named { name: name.into() },
    }
}

fn error_code(reply: &Reply) -> ErrorCode {
    match reply {
        Err(error) => error.code,
        other => panic!("expected an error, got {other:?}"),
    }
}

async fn status(s: &mut Scenario) -> RemoteStatus {
    match s.request(Request::RemoteStatus).await {
        Ok(Outcome::RemoteStatus { status }) => status,
        other => panic!("expected the status, got {other:?}"),
    }
}

fn log_has(s: &Scenario, text: &str) -> bool {
    s.world.log_lines().iter().any(|line| line.contains(text))
}

fn orchestrator_job(s: &Scenario) -> String {
    s.engine().state().remote.orchestrator.job.clone().unwrap().into()
}

fn orchestrator_session(s: &Scenario) -> String {
    s.engine()
        .state()
        .remote
        .orchestrator
        .session_id
        .clone()
        .unwrap()
        .into()
}

/// Every copy Claude Code would have started of a conversation: a move must never cause one.
fn copies(s: &Scenario) -> Vec<String> {
    s.world.read_remote(|remote| remote.copies.clone())
}

// Setting up.

#[tokio::test]
async fn a_first_setup_without_an_account_lists_the_saved_ones_with_their_reserve_marks() {
    let mut s = Scenario::with_accounts(CODE, &["work", "phone"]).await;
    s.request(reserve("phone")).await.unwrap();
    your_setup(&s, None);
    let reply = s.request(setup_request(None, false, false)).await;
    let Err(error) = reply else {
        panic!("expected a refusal, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::RemoteAccountNeeded);
    let Some(ErrorDetails::RemoteAccountNeeded { given, accounts }) = error.details else {
        panic!("expected the saved accounts");
    };
    assert_eq!(given, None);
    let listed: Vec<(Option<String>, bool)> = accounts
        .iter()
        .map(|account| (account.name.clone(), account.reserve))
        .collect();
    assert_eq!(listed, [(Some("work".into()), false), (Some("phone".into()), true)]);
    let unknown = s.request(setup_request(Some("nobody"), false, false)).await;
    assert_eq!(error_code(&unknown), ErrorCode::RemoteAccountNeeded);
    assert_eq!(s.engine().settings().remote, None, "nothing was kept");
}

#[tokio::test]
async fn an_account_that_isnt_a_reserve_needs_a_confirmation_before_the_sign_in() {
    let mut s = Scenario::with_accounts(CODE, &["work"]).await;
    your_setup(&s, None);
    let reply = s.request(setup_request(Some("work"), false, false)).await;
    assert_eq!(error_code(&reply), ErrorCode::RemoteAccountNotReserve);
    assert_eq!(ran_claude(&s), Vec::<ClaudeCommand>::new());
    let reply = s.request(setup_request(Some("work"), true, false)).await;
    let Ok(Outcome::RemoteSetUp {
        sign_in: Some(sign_in),
        orchestrator: None,
        ..
    }) = reply
    else {
        panic!("expected the sign-in step, got {reply:?}");
    };
    assert_eq!(sign_in.command.args, ["auth", "login", "--email", "work@example.com"]);
    assert_eq!(sign_in.command.set_env["CLAUDE_CONFIG_DIR"], REMOTE_CONFIG);
    assert_eq!(sign_in.account.name.as_deref(), Some("work"));
    assert_eq!(s.engine().settings().remote, None, "settings wait for the sign-in");
}

#[tokio::test]
async fn a_first_setup_whose_sign_in_left_no_login_leaves_nothing_behind() {
    let mut s = Scenario::with_accounts(CODE, &["phone"]).await;
    s.request(reserve("phone")).await.unwrap();
    your_setup(&s, None);
    s.request(setup_request(Some("phone"), false, false)).await.unwrap();
    let reply = s.request(setup_request(Some("phone"), false, true)).await;
    assert_eq!(error_code(&reply), ErrorCode::RemoteSignInIncomplete);
    assert!(s.world.actions().contains(&Action::RemovedRemoteConfig));
    assert_eq!(s.engine().settings().remote, None);
}

#[tokio::test]
async fn a_sign_in_on_another_account_is_signed_out_and_named() {
    let mut s = Scenario::with_accounts(CODE, &["work", "phone"]).await;
    s.request(reserve("phone")).await.unwrap();
    your_setup(&s, None);
    s.request(setup_request(Some("phone"), false, false)).await.unwrap();
    signs_in_as(&s, "work");
    let reply = s.request(setup_request(Some("phone"), false, true)).await;
    let Err(error) = reply else {
        panic!("expected a refusal, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::WrongRemoteAccount);
    let Some(ErrorDetails::WrongRemoteAccount { expected, got }) = error.details else {
        panic!("expected both accounts");
    };
    assert_eq!(expected.name.as_deref(), Some("phone"));
    assert_eq!(got.email.as_deref(), Some("work@example.com"));
    assert!(ran(&s, &["auth", "logout"]));
    assert!(s.world.actions().contains(&Action::ForgotRemoteLogin));
    assert!(s.world.actions().contains(&Action::RemovedRemoteConfig));
    assert!(
        !ran_claude(&s)
            .iter()
            .any(|command| command.args.first().map(String::as_str) == Some("--bg"))
    );
}

#[tokio::test]
async fn once_signed_in_setup_keeps_the_settings_and_starts_the_orchestrator_with_its_job() {
    let s = set_up().await;
    let settings = s.engine().settings().remote.clone().unwrap();
    assert_eq!(
        (settings.folder, settings.title.as_str()),
        (PathBuf::from("/src/hub"), TITLE)
    );
    let start = ran_claude(&s)
        .into_iter()
        .find(|command| command.args.first().map(String::as_str) == Some("--bg"))
        .unwrap();
    assert_eq!(
        start.args,
        [
            "--bg",
            "--remote-control",
            TITLE,
            "--name",
            TITLE,
            "--permission-mode",
            "acceptEdits",
            "--append-system-prompt",
            JOB,
            FIRST_MESSAGE
        ]
    );
    assert_eq!(start.folder, Some(PathBuf::from("/src/hub")));
    assert!(start.unset.contains(&"CLAUDECODE".to_owned()));
    let record = &s.engine().state().remote.orchestrator;
    assert!(record.wanted);
    assert!(record.session_id.is_some(), "the job record named its conversation");
}

#[tokio::test]
async fn setup_again_with_another_mode_reflags_the_same_conversation_without_signing_in() {
    let mut s = set_up().await;
    let id = orchestrator_session(&s);
    let before = ran_claude(&s).len();
    let reply = s
        .request(Request::RemoteSetup {
            account: None,
            folder: None,
            mode: Some("plan".into()),
            title: None,
            cwd: None,
            confirm_unreserved: false,
            after_sign_in: false,
        })
        .await;
    let Ok(Outcome::RemoteSetUp {
        sign_in: None,
        orchestrator: Some(orchestrator),
        ..
    }) = reply
    else {
        panic!("expected setup, got {reply:?}");
    };
    assert_eq!(orchestrator.change, OrchestratorChange::Restarted);
    assert!(!orchestrator.new_conversation);
    let after: Vec<Vec<String>> = ran_claude(&s)[before..]
        .iter()
        .map(|command| command.args.clone())
        .collect();
    let job = &id[..8];
    assert_eq!(after[0], ["stop", job]);
    assert_eq!(after[1], ["rm", job]);
    assert_eq!(after[2][..3], ["--bg", "--resume", id.as_str()]);
    assert!(after[2].contains(&"plan".to_owned()));
    assert_eq!(after[2].last().map(String::as_str), Some(RESTART_MESSAGE));
    assert_eq!(copies(&s), Vec::<String>::new());
}

#[tokio::test]
async fn a_new_folder_starts_a_new_conversation_and_retires_the_old_one() {
    let mut s = set_up().await;
    let old = orchestrator_job(&s);
    let reply = s
        .request(Request::RemoteSetup {
            account: None,
            folder: Some("/src/other".into()),
            mode: None,
            title: None,
            cwd: None,
            confirm_unreserved: false,
            after_sign_in: false,
        })
        .await;
    let Ok(Outcome::RemoteSetUp {
        orchestrator: Some(orchestrator),
        ..
    }) = reply
    else {
        panic!("expected setup, got {reply:?}");
    };
    assert!(orchestrator.new_conversation);
    assert!(ran(&s, &["stop", &old]));
    assert!(ran(&s, &["rm", &old]));
    assert_ne!(orchestrator_job(&s), old);
}

#[tokio::test]
async fn another_account_is_refused_while_the_remote_config_is_signed_in() {
    let mut s = set_up().await;
    let reply = s.request(setup_request(Some("work"), true, false)).await;
    assert_eq!(error_code(&reply), ErrorCode::RemoteOtherAccount);
}

#[tokio::test]
async fn setup_refuses_the_home_folder_and_an_untrusted_folder() {
    let mut s = Scenario::with_accounts(CODE, &["phone"]).await;
    your_setup(&s, Some("phone"));
    let at = |folder: &str| Request::RemoteSetup {
        account: Some("phone".into()),
        folder: Some(folder.into()),
        mode: None,
        title: None,
        cwd: None,
        confirm_unreserved: true,
        after_sign_in: false,
    };
    let home = s.request(at("/fake/home")).await;
    assert!(matches!(
        home,
        Err(ref error) if error.details == Some(ErrorDetails::FolderRefused { folder: "/fake/home".into(), why: FolderProblem::Home })
    ));
    assert_eq!(error_code(&s.request(at("/tmp/x")).await), ErrorCode::FolderRefused);
}

// The status.

#[tokio::test]
async fn before_setup_the_status_says_not_set_up_and_moves_are_refused() {
    let mut s = Scenario::with_accounts(CODE, &["work"]).await;
    let status = status(&mut s).await;
    assert_eq!((status.state, status.settings), (RemoteState::NotSetUp, None));
    assert_eq!(error_code(&s.request(on("all")).await), ErrorCode::RemoteNotSetUp);
}

#[tokio::test]
async fn the_status_shows_the_orchestrator_connected_and_each_remote_and_local_session() {
    let mut s = set_up().await;
    local_session(&s, 101, "idle");
    local_session(&s, 102, "idle");
    s.request(on("task 101")).await.unwrap();
    let status = status(&mut s).await;
    assert_eq!(status.state, RemoteState::Running);
    assert_eq!(status.orchestrator.state, OrchestratorState::Connected);
    assert!(
        status
            .orchestrator
            .link
            .unwrap()
            .starts_with("https://claude.ai/code/session_")
    );
    assert_eq!(status.remote.len(), 1);
    assert_eq!(status.remote[0].session_id, id(101));
    let attach = status.remote[0].attach.clone().unwrap();
    assert_eq!(attach.args, ["attach", job(101).as_str()]);
    assert_eq!(attach.set_env["CLAUDE_CONFIG_DIR"], REMOTE_CONFIG);
    assert_eq!(status.local.len(), 1);
    assert_eq!(status.local[0].session_id, id(102));
    assert_eq!(
        status.local[0].attach, None,
        "an interactive session runs in its own terminal"
    );
}

// Making sessions remote.

#[tokio::test]
async fn a_session_made_remote_resumes_in_the_background_with_remote_control_under_its_name() {
    let mut s = set_up().await;
    local_session(&s, 101, "busy");
    let reply = s.request(on("task 101")).await;
    let moved = sessions(&reply);
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].outcome, MoveOutcome::Remote);
    assert_eq!(moved[0].message, "now remote");
    assert!(moved[0].link.is_some());
    assert_eq!(moved[0].attach.as_ref().unwrap().args, ["attach", job(101).as_str()]);
    assert!(!moved[0].attached);
    assert_eq!(signals(&s), [(101, Signal::Terminate)]);
    let resume = ran_claude(&s).pop().unwrap();
    assert_eq!(
        resume.args[..10],
        [
            "--bg",
            "--resume",
            id(101).as_str(),
            "--remote-control",
            "task 101",
            "--name",
            "task 101",
            "--permission-mode",
            "plan",
            "[hotswap] hotswap stopped this session to move it to another account. Continue what you were doing. \
             If you had background work running, check whether it finished, and restart it if needed."
        ]
    );
    assert_eq!(resume.folder, Some(PathBuf::from("/src/app101")));
    assert_eq!(resume.set, [("CLAUDE_CONFIG_DIR".to_owned(), REMOTE_CONFIG.to_owned())]);
    assert!(
        ran(&s, &["rm", &job(101)]),
        "a stale job record on remote would start a copy"
    );
    assert_eq!(copies(&s), Vec::<String>::new());
    assert!(log_has(&s, "remote: task 101 (00000101): now remote"));
}

#[tokio::test]
async fn a_move_queues_an_attach_for_the_sessions_terminal_before_it_stops_anything() {
    let mut s = set_up().await;
    local_session(&s, 101, "idle");
    s.request(on("task 101")).await.unwrap();
    assert_eq!(markers(&s), [terminal_of(101)]);
    let claim = s
        .request(Request::RemoteAttach {
            session: None,
            queued: Some(terminal_of(101)),
        })
        .await;
    let Ok(Outcome::RemoteAttach {
        session_id, command, ..
    }) = claim
    else {
        panic!("expected the attach command, got {claim:?}");
    };
    assert_eq!(session_id, id(101));
    assert_eq!(command.args, ["attach", job(101).as_str()]);
    assert!(markers(&s).is_empty(), "a claimed attach is gone");
    let again = s
        .request(Request::RemoteAttach {
            session: None,
            queued: Some(terminal_of(101)),
        })
        .await;
    assert_eq!(again, Ok(Outcome::NothingQueued { message: None }));
}

#[tokio::test]
async fn a_claim_made_while_the_move_runs_is_answered_when_the_session_starts() {
    let mut s = set_up().await;
    local_session(&s, 101, "idle");
    let mut moving = s.start_request(on("task 101")).await;
    let mut claim = s
        .start_request(Request::RemoteAttach {
            session: None,
            queued: Some(terminal_of(101)),
        })
        .await;
    assert_eq!(claim.answer(), None, "the claim waits for the move");
    s.advance(secs(1)).await;
    let Some(Ok(Outcome::RemoteAttach { command, .. })) = claim.answer() else {
        panic!("expected the attach command");
    };
    assert_eq!(command.args, ["attach", job(101).as_str()]);
    let moved = sessions(&moving.answer().unwrap());
    assert!(moved[0].attached, "the result says the terminal has it");
}

#[tokio::test]
async fn a_queued_attach_ends_after_two_minutes() {
    let mut s = set_up().await;
    local_session(&s, 101, "idle");
    s.request(on("task 101")).await.unwrap();
    s.advance(secs(121)).await;
    assert_eq!(markers(&s), Vec::<String>::new());
    let late = s
        .request(Request::RemoteAttach {
            session: None,
            queued: Some(terminal_of(101)),
        })
        .await;
    assert_eq!(late, Ok(Outcome::NothingQueued { message: None }));
}

#[tokio::test]
async fn a_session_waiting_on_a_prompt_or_without_a_conversation_is_skipped_and_queues_nothing() {
    let mut s = set_up().await;
    local_session(&s, 101, "waiting");
    local_session(&s, 102, "idle");
    s.world.remote(|remote| {
        remote.transcripts.remove(&id(102));
    });
    let moved = sessions(&s.request(on("all")).await);
    assert_eq!(
        moved.iter().map(|session| session.outcome).collect::<Vec<_>>(),
        [MoveOutcome::Skipped, MoveOutcome::Skipped]
    );
    assert!(moved[1].message.contains("no conversation to resume"));
    assert_eq!(signals(&s), Vec::<(u32, Signal)>::new());
    assert_eq!(markers(&s), Vec::<String>::new());
}

#[tokio::test]
async fn a_session_that_outlives_sigterm_is_killed_and_one_that_outlives_both_is_skipped() {
    let mut s = set_up().await;
    local_session(&s, 101, "idle");
    s.world.outlives(101, Signal::Terminate);
    let moved = sessions(&s.request(on("task 101")).await);
    assert_eq!(moved[0].outcome, MoveOutcome::Remote);
    assert_eq!(signals(&s), [(101, Signal::Terminate), (101, Signal::Kill)]);

    local_session(&s, 102, "idle");
    s.world.outlives(102, Signal::Terminate);
    s.world.outlives(102, Signal::Kill);
    let moved = sessions(&s.request(on("task 102")).await);
    assert_eq!(moved[0].message, "skipped: it did not stop");
}

#[tokio::test]
async fn a_process_that_took_a_moved_sessions_pid_never_gets_a_signal() {
    let mut s = set_up().await;
    local_session(&s, 101, "idle");
    s.advance(secs(5)).await;
    // The session exits on SIGTERM, and a new `claude` with the same command line takes its pid at once.
    s.world.reuse_pid(101);
    let started = s.world.now();
    let moved = sessions(&s.request(on("task 101")).await);
    assert_eq!(moved[0].outcome, MoveOutcome::Remote);
    assert_eq!(signals(&s), [(101, Signal::Terminate)]);
    assert_eq!(
        s.world.process_started_at(101),
        Some(started),
        "the new process still runs"
    );
}

#[tokio::test]
async fn a_resumed_session_that_never_connects_or_never_starts_says_so() {
    let mut s = set_up().await;
    s.world.remote(|remote| remote.resumed = Resumed::NeverConnects);
    local_session(&s, 101, "idle");
    assert_eq!(
        sessions(&s.request(on("task 101")).await)[0].outcome,
        MoveOutcome::NotConnected
    );
    s.world.remote(|remote| remote.resumed = Resumed::NeverStarts);
    local_session(&s, 102, "idle");
    let moved = sessions(&s.request(on("task 102")).await);
    assert_eq!(moved[0].outcome, MoveOutcome::NotStarted);
    assert!(moved[0].message.contains(&format!("claude --resume {}", id(102))));
}

#[tokio::test]
async fn a_name_that_matches_nothing_or_several_sessions_is_refused() {
    let mut s = set_up().await;
    local_session(&s, 101, "idle");
    local_session(&s, 102, "idle");
    assert_eq!(error_code(&s.request(on("nobody")).await), ErrorCode::NoSuchSession);
    assert_eq!(error_code(&s.request(on("0000010")).await), ErrorCode::AmbiguousSession);
}

#[tokio::test]
async fn a_move_starts_the_orchestrator_again_when_it_was_stopped() {
    let mut s = set_up().await;
    s.request(off(None)).await.unwrap();
    assert!(!s.engine().state().remote.orchestrator.wanted);
    local_session(&s, 101, "idle");
    let reply = s.request(on("task 101")).await;
    assert!(matches!(
        reply,
        Ok(Outcome::RemoteMoved {
            orchestrator_started: true,
            ..
        })
    ));
    let id = orchestrator_session(&s);
    assert!(
        ran(&s, &["--bg", "--resume", &id, RESTART_MESSAGE]),
        "a wake passes no flags"
    );
}

#[tokio::test]
async fn a_hosts_session_gets_the_move_to_make_itself() {
    let mut s = set_up().await;
    let reply = s
        .request(Request::RemoteOn {
            sessions: None,
            host_sessions: vec![HostSession {
                session_id: "4b1e7c2a-0d3f".into(),
                name: None,
                cwd: Some("/src/app".into()),
            }],
        })
        .await;
    let moved = sessions(&reply);
    assert_eq!(moved[0].outcome, MoveOutcome::Host);
    let Some(HostAction::Remote { command, .. }) = &moved[0].host_action else {
        panic!("expected a move for the host");
    };
    assert_eq!(
        command.args[..4],
        ["--resume", "4b1e7c2a-0d3f", "--remote-control", "4b1e7c2a"]
    );
    assert!(!command.args.contains(&"--bg".to_owned()));
}

// Making sessions local.

/// A session made remote, with a terminal attached to it.
async fn remote_session(s: &mut Scenario, pid: u32) -> u32 {
    local_session(s, pid, "idle");
    s.request(on(&format!("task {pid}"))).await.unwrap();
    s.advance(secs(121)).await;
    let remote_pid = s.world.read_remote(|remote| {
        remote
            .sessions
            .iter()
            .find(|file| file.session_id == id(pid).as_str())
            .unwrap()
            .pid
    });
    s.world
        .attach_client(pid + 500, &job(pid), &format!("/dev/ttys{:03}", pid + 500));
    remote_pid
}

#[tokio::test]
async fn a_session_made_local_stops_on_remote_clears_remote_control_and_resumes_on_your_config() {
    let mut s = set_up().await;
    remote_session(&mut s, 101).await;
    let moved = sessions(&s.request(off(Some("task 101"))).await);
    assert_eq!(moved[0].outcome, MoveOutcome::Local);
    assert_eq!(moved[0].message, "now local");
    assert_eq!(
        signals(&s).last(),
        Some(&(601, Signal::Terminate)),
        "its attach client stopped first"
    );
    let job = job(101);
    let after: Vec<Vec<String>> = ran_claude(&s).iter().map(|command| command.args.clone()).collect();
    let stop = after.iter().position(|args| args == &["stop", job.as_str()]).unwrap();
    assert!(after[stop..].iter().any(|args| args == &["rm", job.as_str()]));
    let resume = ran_claude(&s).pop().unwrap();
    assert_eq!(
        resume.args[..5],
        ["--bg", "--resume", id(101).as_str(), "--name", "task 101"]
    );
    assert!(!resume.args.contains(&"--remote-control".to_owned()));
    assert!(resume.unset.contains(&"CLAUDE_CONFIG_DIR".to_owned()));
    let record = s.world.read_remote(|remote| remote.transcripts[&id(101)].clone());
    assert_eq!(
        record,
        [
            json!({"type": "bridge-session", "sessionId": id(101), "bridgeSessionId": "", "lastSequenceNum": 0})
                .to_string()
        ]
    );
    let key = if cfg!(windows) {
        String::from("pid-1")
    } else {
        String::from("ttys601")
    };
    assert_eq!(markers(&s), [key], "the terminal that showed it gets it back");
    assert_eq!(copies(&s), Vec::<String>::new());
}

#[tokio::test]
async fn making_every_session_local_stops_the_orchestrator_but_keeps_its_conversation() {
    let mut s = set_up().await;
    remote_session(&mut s, 101).await;
    let orchestrator = orchestrator_job(&s);
    let reply = s.request(off(None)).await;
    let Ok(Outcome::RemoteMovedBack {
        sessions,
        orchestrator: Some(change),
    }) = reply
    else {
        panic!("expected a move back, got {reply:?}");
    };
    assert_eq!(sessions.len(), 1, "the orchestrator isn't one of them");
    assert_eq!(change, OrchestratorChange::Stopped);
    assert!(ran(&s, &["stop", &orchestrator]));
    assert!(!ran(&s, &["rm", &orchestrator]));
    assert_eq!(orchestrator_job(&s), orchestrator);
    assert_eq!(status(&mut s).await.state, RemoteState::Stopped);
}

#[tokio::test]
async fn the_orchestrator_cant_be_made_local_by_name() {
    let mut s = set_up().await;
    let reply = s.request(off(Some(TITLE))).await;
    assert_eq!(error_code(&reply), ErrorCode::OrchestratorSession);
}

#[tokio::test]
async fn off_from_inside_the_orchestrator_leaves_it_running() {
    let mut s = set_up().await;
    let orchestrator = s.world.read_remote(|remote| remote.sessions[0].pid);
    s.world.add_process(
        4242,
        ProcessInfo {
            command: String::from("hotswap"),
            tty: None,
            parent: Some(orchestrator),
        },
        [],
    );
    let reply = s
        .request(Request::RemoteOff {
            sessions: Some(SessionSelector::All),
            host_sessions: Vec::new(),
            stop: true,
            caller_pid: Some(4242),
        })
        .await;
    assert!(matches!(
        reply,
        Ok(Outcome::RemoteMovedBack {
            orchestrator: Some(OrchestratorChange::KeptRunning),
            ..
        })
    ));
    assert!(s.engine().state().remote.orchestrator.wanted);
}

// A new remote session.

#[tokio::test]
async fn a_new_remote_session_starts_in_a_trusted_folder_under_the_folders_name() {
    let mut s = set_up().await;
    let reply = s
        .request(Request::RemoteNew {
            folder: "/src/new".into(),
            title: None,
        })
        .await;
    let moved = sessions(&reply);
    assert_eq!(moved[0].outcome, MoveOutcome::Remote);
    assert_eq!(moved[0].message, "new remote session");
    assert_eq!(moved[0].name.as_deref(), Some("new"));
    assert!(moved[0].link.is_some());
    let start = ran_claude(&s).pop().unwrap();
    assert_eq!(
        start.args[..7],
        [
            "--bg",
            "--remote-control",
            "new",
            "--name",
            "new",
            "--permission-mode",
            "acceptEdits"
        ]
    );
    assert_eq!(start.folder, Some(PathBuf::from("/src/new")));
    let missing = s
        .request(Request::RemoteNew {
            folder: "/src/missing".into(),
            title: None,
        })
        .await;
    assert!(matches!(
        missing,
        Err(ref error) if matches!(error.details, Some(ErrorDetails::FolderRefused { why: FolderProblem::NotAFolder, .. }))
    ));
    let untrusted = s
        .request(Request::RemoteNew {
            folder: "/elsewhere".into(),
            title: Some("x".into()),
        })
        .await;
    assert!(matches!(
        untrusted,
        Err(ref error) if matches!(error.details, Some(ErrorDetails::FolderRefused { why: FolderProblem::Untrusted, .. }))
    ));
}

// The orchestrator's checks.

fn orchestrator_pid(s: &Scenario) -> u32 {
    let job = orchestrator_job(s);
    s.world.read_remote(|remote| {
        remote
            .sessions
            .iter()
            .find(|file| file.job_id.as_ref().is_some_and(|found| found == job.as_str()))
            .unwrap()
            .pid
    })
}

#[tokio::test]
async fn an_orchestrator_whose_process_is_gone_is_woken_without_flags() {
    let mut s = set_up().await;
    s.advance(secs(60)).await;
    let id = orchestrator_session(&s);
    s.world.end_process(orchestrator_pid(&s));
    s.world.remote(|remote| remote.sessions.clear());
    s.advance(secs(80)).await;
    assert!(ran(&s, &["--bg", "--resume", &id, RESTART_MESSAGE]));
    assert!(log_has(&s, "restarting the orchestrator: its process is gone"));
    assert_eq!(copies(&s), Vec::<String>::new());
}

#[tokio::test]
async fn an_orchestrator_without_a_connection_for_two_minutes_is_stopped_and_woken() {
    let mut s = set_up().await;
    let pid = orchestrator_pid(&s);
    s.world.remote(|remote| {
        if let Some(file) = remote.sessions.iter_mut().find(|file| file.pid == pid) {
            file.bridge_session_id = None;
        }
    });
    s.advance(secs(240)).await;
    let job = orchestrator_job(&s);
    assert!(ran(&s, &["stop", &job]));
    assert!(log_has(
        &s,
        "restarting the orchestrator: Remote Control is not connected"
    ));
}

#[tokio::test]
async fn claude_codes_background_process_dying_is_started_again_in_time() {
    let mut s = set_up().await;
    s.world.kill_background_process(Config::Remote);
    s.advance(secs(15)).await;
    assert!(ran(&s, &["agents", "--json"]));
    assert!(log_has(
        &s,
        "Claude Code's background process for the remote config was gone"
    ));
    assert!(
        s.world
            .read_remote(|remote| remote.background.contains_key(&Config::Remote))
    );
}

// The remote account's limit.

#[tokio::test]
async fn the_remote_accounts_limit_makes_the_remote_sessions_local() {
    let mut s = set_up().await;
    remote_session(&mut s, 101).await;
    s.world.set_used(Service::Anthropic, "phone", 100.0, 40.0);
    let verdict = s.report(remote_turn(stop_failure(&id(101)))).await;
    assert!(matches!(
        verdict.verdict,
        Outcome::Done {
            reason: DoneReason::RemoteLimit
        }
    ));
    s.advance(secs(1)).await;
    assert!(ran_claude(&s).iter().any(|command| command.args.starts_with(&[
        "--bg".to_owned(),
        "--resume".to_owned(),
        id(101)
    ]) && !command.args.contains(&"--remote-control".to_owned())));
    assert!(log_has(&s, "making the remote sessions local"));
}

#[tokio::test]
async fn a_limit_with_no_sessions_to_move_doesnt_take_the_two_minute_slot() {
    let mut s = set_up().await;
    s.world.set_used(Service::Anthropic, "phone", 100.0, 40.0);
    s.report(remote_turn(stop_failure("someone"))).await;
    assert_eq!(s.engine().state().remote.moved_back_at, None);
}

#[tokio::test]
async fn the_orchestrators_own_limit_restarts_it_with_the_limit_message_once_it_resets() {
    let mut s = set_up().await;
    let id = orchestrator_session(&s);
    s.world.set_used(Service::Anthropic, "phone", 100.0, 40.0);
    s.report(remote_turn(stop_failure(&id))).await;
    let until = s.engine().state().remote.orchestrator.limit_until.unwrap();
    s.world.set_used(Service::Anthropic, "phone", 0.0, 40.0);
    s.advance(until.duration_since(s.world.now()) + secs(120)).await;
    assert!(ran(&s, &["--bg", "--resume", &id, LIMIT_MESSAGE]));
}

#[tokio::test]
async fn a_short_rate_limit_with_room_left_moves_nothing() {
    let mut s = set_up().await;
    remote_session(&mut s, 101).await;
    let reply = s.report(remote_turn(stop_failure(&id(101)))).await;
    assert!(matches!(
        reply.verdict,
        Outcome::Done {
            reason: DoneReason::NothingToDo
        }
    ));
    assert!(log_has(&s, "has room; nothing moves"));
}

fn remote_turn(mut turn: hotswap_protocol::session::TurnEnded) -> hotswap_protocol::session::TurnEnded {
    turn.remote = true;
    turn
}

// Removing remote.

#[tokio::test]
async fn remove_makes_every_session_local_forgets_the_orchestrator_signs_out_and_deletes_the_config() {
    let mut s = set_up().await;
    remote_session(&mut s, 101).await;
    let orchestrator = orchestrator_job(&s);
    let reply = s.request(Request::RemoteRemove { caller_pid: None }).await;
    let Ok(Outcome::RemoteRemoved { removed }) = reply else {
        panic!("expected a removal, got {reply:?}");
    };
    assert_eq!(removed.sessions[0].outcome, MoveOutcome::Local);
    assert!(removed.orchestrator_stopped);
    assert_eq!(removed.signed_out.unwrap().email.as_deref(), Some("phone@example.com"));
    assert_eq!(removed.folder, Some(FolderRemoval::Deleted));
    assert!(ran(&s, &["rm", &orchestrator]));
    assert!(ran(&s, &["auth", "logout"]));
    assert!(s.world.actions().contains(&Action::ForgotRemoteLogin));
    assert_eq!(s.engine().settings().remote, None);
    assert_eq!(s.engine().state().remote.orchestrator.job, None);
    assert_eq!(status(&mut s).await.state, RemoteState::NotSetUp);
}

#[tokio::test]
async fn remove_from_inside_the_orchestrator_is_refused() {
    let mut s = set_up().await;
    let orchestrator = s.world.read_remote(|remote| remote.sessions[0].pid);
    s.world.add_process(
        4242,
        ProcessInfo {
            command: String::from("hotswap"),
            tty: None,
            parent: Some(orchestrator),
        },
        [],
    );
    let reply = s.request(Request::RemoteRemove { caller_pid: Some(4242) }).await;
    assert_eq!(error_code(&reply), ErrorCode::InsideOrchestrator);
}

// Events.

#[tokio::test]
async fn subscribers_hear_of_sessions_made_remote_and_made_local_by_the_limit() {
    let mut s = set_up().await;
    let mut events = s.subscribe(Some(&[CODE]), None).await;
    remote_session(&mut s, 101).await;
    s.world.set_used(Service::Anthropic, "phone", 100.0, 40.0);
    s.report(remote_turn(stop_failure(&id(101)))).await;
    s.advance(secs(1)).await;
    let kinds: Vec<Event> = events.events().into_iter().map(|envelope| envelope.event).collect();
    assert!(kinds.iter().any(|event| matches!(event, Event::RemoteMoved { .. })));
    assert!(kinds.iter().any(|event| matches!(
        event,
        Event::RemoteMovedBack {
            trigger: MoveTrigger::UsageLimit,
            ..
        }
    )));
}
