//! The daemon: the engine on a single-threaded runtime, serving the API on the local socket or named pipe
//! until a shutdown request or a signal stops it. A stop ends within `core::stop::LIMIT` whatever the
//! daemon is doing: the engine leaves a step that doesn't finish, the connections and work off the loop
//! get a bounded time, and the signal watch exits the process if all that still runs over.

mod connection;
mod signals;

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hotswap_adapters::{Env, FileStore, LOCK_FILE, RealPorts, SystemClock, create_private_dir};
use hotswap_core::stop::{BACKGROUND, DRAIN};
use hotswap_engine::ports::Store;
use hotswap_engine::state::LoadError;
use hotswap_engine::{Engine, EventReceiver, Inbox, Stops, log_line};
use hotswap_protocol::frame::{FrameError, encode};
use hotswap_protocol::hello::{API_VERSION, DaemonHello, DaemonInfo, capabilities};
use hotswap_protocol::reply::DaemonMessage;
use thiserror::Error;
use tokio::task::JoinSet;
use tokio::time::timeout;

use self::signals::{Phase, Progress};
use crate::endpoint::{self, Listener};
use crate::local;

/// The pause after accepting a connection failed.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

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
    let address = endpoint::address(env);
    let (events, receiver) = hotswap_engine::channel();
    let (inbox, stops) = Inbox::new(events.clone());
    // Signals are caught first, on a thread of their own, so a stop works from here on.
    let progress = Progress::default();
    signals::start(inbox.clone(), log.clone(), address.file(), progress.clone())?;
    // The ports are built from the settings; the engine then loads its own copy.
    let ports = RealPorts::new(env, &local::settings(env)?);
    let mut engine = Engine::load(ports)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(io_error("start the runtime"))?;
    let result = runtime.block_on(async {
        let mut listener = Listener::bind(&address).map_err(io_error("open the socket"))?;
        engine.start(&events);
        drop(events);
        let loop_ends = Loop { receiver, stops };
        let result = serve(engine, loop_ends, &mut listener, &inbox, log, &progress).await;
        log.write("daemon: stopped");
        // Closed last, so a socket's absence means the daemon is done.
        listener.close();
        result
    });
    // Work off the loop that never ends, such as a read held by a prompt nobody answers, mustn't keep the
    // process alive.
    progress.set(Phase::Ending);
    runtime.shutdown_timeout(BACKGROUND.unsigned_abs());
    result
}

/// Takes the lock that makes this the folders' only daemon, or `None` when another daemon holds it. The
/// OS drops the lock when the process ends, however it ends.
fn lock(data: &Path) -> Result<Option<File>, DaemonError> {
    create_private_dir(data).map_err(io_error("create hotswap's folder"))?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, hotswap_adapters::mode::OWNER_ONLY_FILE);
    let file = options
        .open(data.join(LOCK_FILE))
        .map_err(io_error("open hotswap.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(io_error("lock hotswap.lock")(error)),
    }
}

/// The engine's ends of its channels.
struct Loop {
    receiver: EventReceiver,
    stops: Stops,
}

async fn serve(
    engine: Engine<RealPorts>,
    loop_ends: Loop,
    listener: &mut Listener,
    inbox: &Inbox,
    log: &Log,
    progress: &Progress,
) -> Result<(), DaemonError> {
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
    // Logged once the login files are watched, so a login written after this line is never missed.
    log.write(&format!("daemon: started (pid {})", std::process::id()));
    progress.set(Phase::Running);
    let mut connections = JoinSet::new();
    let accept = async {
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok(stream) => {
                        connections.spawn(connection::serve(stream, inbox.clone(), Arc::clone(&hello), log.clone()));
                    }
                    Err(error) => {
                        log.write(&format!("daemon: couldn't accept a connection: {error}"));
                        // Such as running out of file handles, which won't clear at once.
                        tokio::time::sleep(ACCEPT_RETRY).await;
                    }
                },
                Some(_) = connections.join_next() => {}
            }
        }
    };
    tokio::select! {
        () = engine.run(loop_ends.receiver, loop_ends.stops) => {}
        () = accept => {}
    }
    progress.set(Phase::Draining);
    let _ = timeout(DRAIN.unsigned_abs(), async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    Ok(())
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
