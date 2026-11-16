//! The daemon: the engine on a single-threaded runtime, serving the API on the local socket or named pipe
//! until a shutdown request or a signal stops it.

mod connection;

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hotswap_adapters::{Env, FileStore, LOCK_FILE, RealPorts, SystemClock, create_private_dir};
use hotswap_engine::ports::Store;
use hotswap_engine::state::LoadError;
use hotswap_engine::{Engine, Event, EventSender, Responder, log_line};
use hotswap_protocol::frame::{FrameError, encode};
use hotswap_protocol::hello::{API_VERSION, DaemonHello, DaemonInfo, capabilities};
use hotswap_protocol::reply::DaemonMessage;
use hotswap_protocol::request::Request;
use thiserror::Error;
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::endpoint::{self, Listener};
use crate::local;

/// The pause after accepting a connection failed.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);
/// How long answers already sent get to reach their clients when the daemon stops.
const DRAIN_WAIT: Duration = Duration::from_secs(1);

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error(transparent)]
    Load(#[from] LoadError),
    #[error("couldn't {what}: {source}")]
    Io {
        what: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("couldn't write the daemon's hello: {0}")]
    Hello(#[source] FrameError),
}

fn io_error(what: &'static str) -> impl FnOnce(io::Error) -> DaemonError {
    move |source| DaemonError::Io { what, source }
}

/// Runs the daemon until it is stopped. When another daemon already runs for these folders, says so and
/// returns, so a service manager doesn't keep restarting it.
///
/// # Errors
///
/// Returns an error when the daemon can't start: its files don't load, or the socket can't be opened.
/// The error is in the log too, since a daemon started in the background has no terminal.
pub fn run(env: &Env) -> Result<(), DaemonError> {
    #[cfg(windows)]
    hotswap_adapters::detach::release_own_console();
    let log = Log(Arc::new(FileStore::new(&env.folders)));
    let result = start(env, &log);
    if let Err(error) = &result {
        log.write(&format!("daemon: {error}"));
    }
    result
}

fn start(env: &Env, log: &Log) -> Result<(), DaemonError> {
    let Some(_lock) = lock(&env.folders.data)? else {
        eprintln!("hotswap: a daemon is already running");
        return Ok(());
    };
    // The ports are built from the settings; the engine then loads its own copy.
    let ports = RealPorts::new(env, &local::settings(env)?);
    let engine = Engine::load(ports)?;
    let address = endpoint::address(env);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(io_error("start the runtime"))?;
    runtime.block_on(async {
        let mut listener = Listener::bind(&address).map_err(io_error("open the socket"))?;
        let result = serve(engine, &mut listener, log).await;
        log.write("daemon: stopped");
        // Closed last, so a socket's absence means the daemon is done.
        listener.close();
        result
    })
}

/// Takes the lock that makes this the folders' only daemon, or `None` when another daemon holds it. The
/// OS drops the lock when the process ends, however it ends.
fn lock(data: &Path) -> Result<Option<File>, DaemonError> {
    create_private_dir(data).map_err(io_error("create hotswap's folder"))?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options
        .open(data.join(LOCK_FILE))
        .map_err(io_error("open hotswap.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(io_error("lock hotswap.lock")(error)),
    }
}

async fn serve(mut engine: Engine<RealPorts>, listener: &mut Listener, log: &Log) -> Result<(), DaemonError> {
    let hello: Arc<[u8]> = encode(&DaemonMessage::Hello(DaemonHello {
        api_version: API_VERSION,
        daemon: DaemonInfo {
            version: String::from(env!("CARGO_PKG_VERSION")),
            run_id: engine.run_id().to_owned(),
        },
        capabilities: capabilities(),
    }))
    .map_err(DaemonError::Hello)?
    .into();
    let (events, receiver) = hotswap_engine::channel();
    engine.start(&events);
    let mut signals = StopSignals::listen().map_err(io_error("listen for signals"))?;
    // Logged once the login files are watched, so a login written after this line is never missed.
    log.write(&format!("daemon: started (pid {})", std::process::id()));
    let mut connections = JoinSet::new();
    let accept = async {
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok(stream) => {
                        connections.spawn(connection::serve(stream, events.clone(), Arc::clone(&hello), log.clone()));
                    }
                    Err(error) => {
                        log.write(&format!("daemon: couldn't accept a connection: {error}"));
                        // Such as running out of file handles, which won't clear at once.
                        tokio::time::sleep(ACCEPT_RETRY).await;
                    }
                },
                Some(_) = connections.join_next() => {}
                // A signal stops the daemon the same way a request does: after the events before it.
                () = signals.recv() => shut_down(&events),
            }
        }
    };
    tokio::select! {
        () = engine.run(receiver) => {}
        () = accept => {}
    }
    let _ = timeout(DRAIN_WAIT, async { while connections.join_next().await.is_some() {} }).await;
    Ok(())
}

/// What stops the daemon from outside: SIGTERM and SIGINT.
#[cfg(unix)]
struct StopSignals {
    terminate: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl StopSignals {
    fn listen() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            terminate: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    async fn recv(&mut self) {
        tokio::select! {
            _ = self.terminate.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}

/// What stops the daemon from outside: Ctrl-C, Ctrl-Break, and closing the console it runs in.
#[cfg(windows)]
struct StopSignals {
    interrupt: tokio::signal::windows::CtrlC,
    interrupt_break: tokio::signal::windows::CtrlBreak,
    close: tokio::signal::windows::CtrlClose,
}

#[cfg(windows)]
impl StopSignals {
    fn listen() -> io::Result<Self> {
        use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close};
        Ok(Self {
            interrupt: ctrl_c()?,
            interrupt_break: ctrl_break()?,
            close: ctrl_close()?,
        })
    }

    async fn recv(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.interrupt_break.recv() => {}
            _ = self.close.recv() => {}
        }
    }
}

fn shut_down(events: &EventSender) {
    let (responder, _) = Responder::new();
    // Sending fails only when the loop has stopped already, which is what was asked.
    let _ = events.send(Event::Request {
        request: Request::DaemonShutdown,
        responder,
    });
}

/// The daemon's own lines in `hotswap.log`, beside the engine's.
#[derive(Clone)]
struct Log(Arc<FileStore>);

impl Log {
    fn write(&self, message: &str) {
        // A log that can't be written has nowhere to report it.
        let _ = self.0.append_log(&log_line(&SystemClock, message));
    }
}
