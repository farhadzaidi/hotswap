//! The client's side of the API, for commands and the hook client: blocking standard-library I/O and no
//! async runtime, so either starts in about a millisecond. Each request gets its own connection.

use std::fs::{File, TryLockError};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use hotswap_adapters::Env;
use hotswap_adapters::service::{BackgroundService, SystemService};
use hotswap_core::output::messages;
use hotswap_core::paths::LOCK_FILE;
use hotswap_engine::ports::PortError;
use hotswap_protocol::error::{ApiError, ErrorCode};
use hotswap_protocol::frame::{FrameError, encode, read_frame};
use hotswap_protocol::hello::{API_VERSION, ClientHello, ClientInfo, DaemonHello};
use hotswap_protocol::reply::{DaemonMessage, Outcome};
use hotswap_protocol::request::Request;
use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;

use crate::endpoint::{self, Address, Stream};

/// How long a daemon this command started gets to answer, or one it stopped gets to go.
const START_WAIT: Duration = Duration::from_secs(5);
/// The first pause before asking a starting daemon again; it doubles up to the longest.
const FIRST_RETRY: Duration = Duration::from_millis(5);
const LONGEST_RETRY: Duration = Duration::from_millis(100);

/// The capabilities hotswap's own commands and hook client can need: every request kind but the ones only
/// hosts send, and every request field added later. A daemon that lacks one can't serve this build.
pub fn needed() -> impl Iterator<Item = &'static str> {
    const HOSTS_ONLY: [&str; 3] = ["events.subscribe", "session.hold", "session.recovery"];
    Request::KINDS
        .into_iter()
        .filter(|kind| !HOSTS_ONLY.contains(kind))
        .chain(Request::FIELDS)
}

#[derive(Debug, Error)]
pub enum ClientError {
    /// The daemon speaks another API version, lacks something the request needs, or answered something
    /// this build can't read: all one thing to the user, a daemon of another build.
    #[error("{}", messages::daemon_other_version())]
    OtherVersion,
    /// The daemon didn't carry out the request; its message says why.
    #[error(transparent)]
    Refused(ApiError),
    #[error("the daemon stopped without answering; try again")]
    Closed,
    /// The daemon didn't start, with where its log is.
    #[error("{}", messages::see_log("the daemon didn't start", .0))]
    NotStarted(String),
    #[error("the daemon didn't stop")]
    NotStopped,
    #[error("couldn't start the daemon: {0}")]
    Start(#[source] io::Error),
    #[error("couldn't start the daemon through the background service: {0}")]
    Service(#[source] PortError),
    #[error("couldn't reach the daemon: {0}")]
    Connect(#[source] io::Error),
    #[error("lost the connection to the daemon: {0}")]
    Frame(#[source] FrameError),
}

impl From<FrameError> for ClientError {
    fn from(error: FrameError) -> Self {
        match error {
            FrameError::Io(error) if error.kind() == io::ErrorKind::UnexpectedEof => ClientError::Closed,
            error => ClientError::Frame(error),
        }
    }
}

/// A request's result: the hello of the daemon that answered, the result as this build reads it, and the
/// result as the daemon sent it, so a newer daemon's values survive for a client that passes them on.
#[derive(Debug)]
pub struct Reply {
    pub hello: DaemonHello,
    pub outcome: Outcome,
    pub raw: Value,
}

pub struct Client {
    address: Address,
    /// The lock a running daemon holds until its process ends.
    lock: PathBuf,
    service: SystemService,
    /// The log, as shown, which a failure inside hotswap points to.
    log: String,
}

impl Client {
    pub fn new(env: &Env) -> Self {
        Self {
            address: endpoint::address(env),
            lock: env.folders.data.join(LOCK_FILE),
            service: SystemService::new(env),
            log: env.tilde(&env.folders.log()),
        }
    }

    pub fn address(&self) -> &Address {
        &self.address
    }

    /// Whether this home's background service is installed, which then starts the daemon and keeps it
    /// running. Another home's service runs that home's daemon, so it doesn't count.
    pub fn service_installed(&self) -> bool {
        self.service.is_installed()
    }

    /// Sends one request and waits for its result, skipping progress. When no daemon answers, starts one
    /// and tries again.
    ///
    /// # Errors
    ///
    /// Returns an error when no daemon answers, it can't serve the request, it refuses it, or the
    /// connection fails.
    pub fn call(&self, request: &Request) -> Result<Reply, ClientError> {
        exchange(self.connect_or_start()?, request).map_err(|error| self.pointing_to_log(error))
    }

    /// Sends one request to a running daemon and waits for its result, however long it takes. Starts no
    /// daemon: `None` when none runs.
    ///
    /// # Errors
    ///
    /// Returns an error when the daemon can't serve the request, refuses it, or the connection fails.
    pub fn call_if_running(&self, request: &Request) -> Result<Option<Reply>, ClientError> {
        self.connect()?
            .map(|stream| exchange(stream, request))
            .transpose()
            .map_err(|error| self.pointing_to_log(error))
    }

    /// A failure inside hotswap, which the daemon logged, says where the log is: the daemon can't know where
    /// a client sees it.
    fn pointing_to_log(&self, error: ClientError) -> ClientError {
        match error {
            ClientError::Refused(error) if error.code == ErrorCode::Internal => ClientError::Refused(ApiError {
                message: messages::see_log(&error.message, &self.log),
                ..error
            }),
            error => error,
        }
    }

    /// Whether a daemon answers, after starting one when `start` is set and none does. It sends nothing: the
    /// daemon says hello as soon as a client connects, whatever its version.
    ///
    /// # Errors
    ///
    /// Returns an error when the daemon can't be reached or started, or doesn't say hello.
    pub fn answers(&self, start: bool) -> Result<bool, ClientError> {
        let stream = if start {
            Some(self.connect_or_start()?)
        } else {
            self.connect()?
        };
        let Some(mut stream) = stream else {
            return Ok(false);
        };
        let hello: Value = read_frame(&mut stream)?;
        match DaemonMessage::deserialize(&hello) {
            Ok(DaemonMessage::Hello(_)) => Ok(true),
            _ => Err(ClientError::OtherVersion),
        }
    }

    /// Stops a running daemon and waits until it is gone. Returns whether one was running.
    ///
    /// # Errors
    ///
    /// Returns an error when the daemon can't be asked to stop, or doesn't.
    pub fn shut_down(&self) -> Result<bool, ClientError> {
        if !asked_to_stop(self.call_if_running(&Request::DaemonShutdown))? {
            return Ok(false);
        }
        // The daemon lets go of its lock only as its process ends; until then a new one would find it
        // still running and leave.
        let deadline = Instant::now() + START_WAIT;
        while self.lock_held()? {
            if Instant::now() >= deadline {
                return Err(ClientError::NotStopped);
            }
            thread::sleep(FIRST_RETRY);
        }
        Ok(true)
    }

    /// Whether a daemon process holds the lock.
    fn lock_held(&self) -> Result<bool, ClientError> {
        let file = match File::open(&self.lock) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(ClientError::Connect(error)),
        };
        match file.try_lock_shared() {
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(error)) => Err(ClientError::Connect(error)),
        }
    }

    fn connect_or_start(&self) -> Result<Stream, ClientError> {
        if let Some(stream) = self.connect()? {
            return Ok(stream);
        }
        let mut daemon = start(&self.service)?;
        let deadline = Instant::now() + START_WAIT;
        let mut pause = FIRST_RETRY;
        loop {
            thread::sleep(pause);
            if let Some(stream) = self.connect()? {
                return Ok(stream);
            }
            // A daemon that found another one running exits with success, and the other one answers soon.
            let failed = daemon
                .as_mut()
                .is_some_and(|daemon| matches!(daemon.try_wait(), Ok(Some(status)) if !status.success()));
            if failed || Instant::now() >= deadline {
                return Err(ClientError::NotStarted(self.log.clone()));
            }
            pause = (pause * 2).min(LONGEST_RETRY);
        }
    }

    /// Connects to the daemon, or `None` when none listens.
    fn connect(&self) -> Result<Option<Stream>, ClientError> {
        endpoint::connect(&self.address).map_err(ClientError::Connect)
    }
}

/// Whether a daemon was running to be asked to stop. One already stopping, such as one its service manager
/// just stopped, can answer that it is stopping, or take the connection and close it unanswered: it is
/// going either way.
fn asked_to_stop(asked: Result<Option<Reply>, ClientError>) -> Result<bool, ClientError> {
    match asked {
        Ok(reply) => Ok(reply.is_some()),
        Err(ClientError::Closed) => Ok(true),
        Err(ClientError::Refused(error)) if error.code == ErrorCode::ShuttingDown => Ok(true),
        Err(ClientError::Frame(FrameError::Io(error)))
            if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) =>
        {
            Ok(true)
        }
        Err(error) => Err(error),
    }
}

/// The handshake, the request, and its result. The hello and the request go out together, so the
/// handshake costs no round trip, and the daemon's hello is checked once it arrives: a daemon that lacks
/// the request's kind refuses it unread. A request that sets a field added later waits for the hello
/// instead, since a daemon without that field's capability would ignore the field and carry out another
/// request, such as spending a different reset.
fn exchange(mut stream: Stream, request: &Request) -> Result<Reply, ClientError> {
    let hello = ClientHello {
        api_version: API_VERSION,
        client: ClientInfo {
            name: String::from("hotswap"),
            version: String::from(env!("CARGO_PKG_VERSION")),
        },
    };
    let needs = request.needs();
    let hello = if needs.iter().any(|need| Request::FIELDS.contains(need)) {
        stream.write_all(&encode(&hello)?).map_err(FrameError::Io)?;
        let hello = check_hello(&mut stream, &needs)?;
        stream.write_all(&encode(request)?).map_err(FrameError::Io)?;
        hello
    } else {
        let mut opening = encode(&hello)?;
        opening.extend(encode(request)?);
        stream.write_all(&opening).map_err(FrameError::Io)?;
        check_hello(&mut stream, &needs)?
    };
    loop {
        let message: Value = read_frame(&mut stream)?;
        match DaemonMessage::deserialize(&message).map_err(|_| ClientError::OtherVersion)? {
            DaemonMessage::Result { result } => {
                let raw = message.get("result").cloned().unwrap_or_default();
                return Ok(Reply {
                    hello,
                    outcome: result,
                    raw,
                });
            }
            DaemonMessage::Error { error } => return Err(ClientError::Refused(error)),
            // Progress, and messages from a newer daemon that this build doesn't know.
            DaemonMessage::Hello(_)
            | DaemonMessage::Progress { .. }
            | DaemonMessage::Event(_)
            | DaemonMessage::Other => {}
        }
    }
}

/// Reads the daemon's hello, and checks that it speaks this build's API version and has the capabilities the
/// request needs: its kind, and each field added later that it sets, which an older daemon would ignore.
fn check_hello(stream: &mut Stream, needs: &[&'static str]) -> Result<DaemonHello, ClientError> {
    let hello: Value = read_frame(stream)?;
    // A daemon from before this API version says hello in another shape, which reads as another version.
    let hello = match DaemonMessage::deserialize(&hello) {
        Ok(DaemonMessage::Hello(hello)) if hello.api_version == API_VERSION => hello,
        _ => return Err(ClientError::OtherVersion),
    };
    if needs
        .iter()
        .any(|&need| !hello.capabilities.iter().any(|capability| capability == need))
    {
        return Err(ClientError::OtherVersion);
    }
    Ok(hello)
}

/// Starts the daemon: through the background service when it is installed for this home, so the service
/// manager keeps it running, else as this command's child. Returns the child.
fn start(service: &impl BackgroundService) -> Result<Option<Child>, ClientError> {
    if service.is_installed() {
        service.start().map_err(ClientError::Service)?;
        return Ok(None);
    }
    start_daemon().map(Some)
}

/// Starts `hotswap daemon` in the background. Its output goes nowhere; it writes to the log.
fn start_daemon() -> Result<Child, ClientError> {
    let exe = std::env::current_exe().map_err(ClientError::Start)?;
    let mut command = Command::new(exe);
    command
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut command);
    command.spawn().map_err(ClientError::Start)
}

/// Its own process group, so a Ctrl-C meant for this command doesn't stop the daemon too.
#[cfg(unix)]
fn detach(command: &mut Command) {
    std::os::unix::process::CommandExt::process_group(command, 0);
}

/// No console, so closing this command's window doesn't stop the daemon, its own process group, so a
/// Ctrl-C meant for this command doesn't either, and none of this command's standard handles.
#[cfg(windows)]
fn detach(command: &mut Command) {
    /// `DETACHED_PROCESS` and `CREATE_NEW_PROCESS_GROUP`.
    const FLAGS: u32 = 0x0000_0008 | 0x0000_0200;
    std::os::windows::process::CommandExt::creation_flags(command, FLAGS);
    hotswap_adapters::detach::keep_standard_handles();
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use hotswap_adapters::service::ServiceSpec;
    use hotswap_core::setup::ServiceState;

    use super::*;

    #[test]
    fn a_daemon_without_the_host_only_requests_still_serves_this_build() {
        let needed: Vec<_> = needed().collect();
        assert!(!needed.contains(&"events.subscribe"), "{needed:?}");
        assert!(!needed.contains(&"session.hold"), "{needed:?}");
        assert!(needed.contains(&"session.turn_ended"), "{needed:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_reset_of_a_kind_waits_for_a_daemon_that_supports_it_to_say_hello() {
        use std::io::Read;

        use hotswap_protocol::frame::write_frame;
        use serde_json::json;

        let (client, mut daemon) = Stream::pair().unwrap();
        let wire_request = json!({
            "type": "accounts.reset",
            "name": "work",
            "kind": "weekly",
        });
        let request = Request::deserialize(&wire_request).unwrap();
        let server = thread::spawn(move || {
            let hello: Value = read_frame(&mut daemon).unwrap();
            assert_eq!(hello["type"], "hello");
            daemon.set_nonblocking(true).unwrap();
            assert_eq!(daemon.read(&mut [0]).unwrap_err().kind(), io::ErrorKind::WouldBlock);
            daemon.set_nonblocking(false).unwrap();
            write_frame(
                &mut daemon,
                &json!({
                    "type": "hello",
                    "api_version": 1,
                    "daemon": {"version": "0.0.1", "run_id": "test"},
                    "capabilities": ["accounts.reset", "accounts.reset.kind"],
                }),
            )
            .unwrap();
            let received: Value = read_frame(&mut daemon).unwrap();
            assert_eq!(received["type"], "accounts.reset");
            assert_eq!(received["name"], "work");
            assert_eq!(received["kind"], "weekly");
            write_frame(
                &mut daemon,
                &json!({
                    "type": "error",
                    "error": {"code": "no_such_account", "message": "no such account"},
                }),
            )
            .unwrap();
        });

        let reply = exchange(client, &request);

        assert!(
            matches!(&reply, Err(ClientError::Refused(error)) if error.code == ErrorCode::NoSuchAccount),
            "{reply:?}"
        );
        server.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_daemon_already_stopping_counts_as_stopping_when_asked_to_stop() {
        let (client, daemon) = Stream::pair().unwrap();
        drop(daemon);
        assert!(asked_to_stop(exchange(client, &Request::DaemonShutdown).map(Some)).unwrap());
        let stopping = ApiError {
            code: ErrorCode::ShuttingDown,
            message: String::from("the daemon stopped before it answered"),
            details: None,
        };
        assert!(asked_to_stop(Err(ClientError::Refused(stopping))).unwrap());
        assert!(!asked_to_stop(Ok(None)).unwrap());
        assert!(matches!(
            asked_to_stop(Err(ClientError::OtherVersion)),
            Err(ClientError::OtherVersion)
        ));
    }

    /// A service manager that only records what it was asked.
    #[derive(Default)]
    struct Recorder(RefCell<Vec<&'static str>>);

    impl BackgroundService for Recorder {
        fn is_installed(&self) -> bool {
            true
        }

        fn status(&self) -> ServiceState {
            ServiceState::Installed { loaded: true }
        }

        fn install(&self, _spec: &ServiceSpec) -> Result<(), PortError> {
            self.0.borrow_mut().push("install");
            Ok(())
        }

        fn uninstall(&self) -> Result<(), PortError> {
            self.0.borrow_mut().push("uninstall");
            Ok(())
        }

        fn start(&self) -> Result<(), PortError> {
            self.0.borrow_mut().push("start");
            Ok(())
        }
    }

    #[test]
    fn an_installed_service_starts_the_daemon_instead_of_this_command() {
        let service = Recorder::default();
        assert!(start(&service).unwrap().is_none());
        assert_eq!(*service.0.borrow(), ["start"]);
    }
}
