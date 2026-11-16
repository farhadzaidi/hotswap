//! The stop watch: a thread of its own that catches the signals that stop the daemon, and makes every
//! stop, by a signal or by a client, end within `core::stop::LIMIT`. Being apart from the daemon's own
//! thread, it sees a signal and keeps its limit whatever that thread is doing.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc as std_mpsc;
use std::thread;
use std::time::Duration;

use hotswap_core::stop::{self, Signal, SignalAction};
use hotswap_engine::Inbox;
use tokio::time::Instant;

use super::{DaemonError, Log, io_error};

/// How long a line to the log gets before the watch goes on without it, since a log on a disk that hangs
/// mustn't hold an exit.
const LOG_WAIT: Duration = Duration::from_millis(500);

/// How far the daemon's own thread got, so a stop that runs out of time can say what it waited for.
#[derive(Debug, Clone, Default)]
pub(super) struct Progress(Arc<AtomicU8>);

/// Where the daemon's own thread is, from its start to its end, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Phase {
    Starting,
    Running,
    Draining,
    Ending,
}

impl Phase {
    const ALL: [Phase; 4] = [Phase::Starting, Phase::Running, Phase::Draining, Phase::Ending];

    /// What a stop that ran out of time in this phase was waiting for.
    fn waiting_for(self) -> &'static str {
        match self {
            Phase::Starting => "it was still starting",
            Phase::Running => "its loop hadn't stopped",
            Phase::Draining => "its clients' connections hadn't closed",
            Phase::Ending => "work off its loop hadn't ended",
        }
    }
}

impl Progress {
    pub(super) fn set(&self, phase: Phase) {
        self.0.store(phase as u8, Ordering::Relaxed);
    }

    fn phase(&self) -> Phase {
        let index = usize::from(self.0.load(Ordering::Relaxed));
        Phase::ALL.get(index).copied().unwrap_or(Phase::Starting)
    }
}

/// Starts the watch. Signals are caught from when this returns.
///
/// # Errors
///
/// Returns an error when the thread or its signal handlers can't be set up.
pub(super) fn start(inbox: Inbox, log: Log, socket: Option<PathBuf>, progress: Progress) -> Result<(), DaemonError> {
    let (ready, listening) = std_mpsc::channel();
    let watch = move || {
        let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(error) => return drop(ready.send(Err(error))),
        };
        runtime.block_on(async move {
            let mut signals = match StopSignals::listen() {
                Ok(signals) => signals,
                Err(error) => return drop(ready.send(Err(error))),
            };
            let _ = ready.send(Ok(()));
            let ending = Ending { log, socket, progress };
            watch(&mut signals, &inbox, &ending, stop::LIMIT.unsigned_abs()).await;
        });
    };
    thread::Builder::new()
        .name(String::from("hotswap-signals"))
        .spawn(watch)
        .map_err(io_error("start the signal watch"))?;
    match listening.recv() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(io_error("listen for signals")(error)),
        Err(_) => Err(io_error("listen for signals")(io::Error::other(
            "the signal watch ended",
        ))),
    }
}

/// Where signals come from.
trait Signals {
    async fn recv(&mut self) -> Signal;
}

/// What the watch does to the process: log, and exit.
trait Exit {
    fn log(&self, line: &str);
    /// What the daemon was still waiting for, for the log.
    fn waiting_for(&self) -> &'static str;
    /// Exits the process. A real exit never returns.
    fn now(&self);
}

/// Acts on each signal as `core::stop` says, starts the limit when a stop is asked by either way, and exits
/// when the limit passes. Returns only after an exit.
async fn watch(signals: &mut impl Signals, inbox: &Inbox, exit: &impl Exit, limit: Duration) {
    let mut asked = inbox.stop_asked();
    let mut deadline: Option<Instant> = None;
    loop {
        tokio::select! {
            signal = signals.recv() => match stop::on_signal(signal, deadline.is_some()) {
                SignalAction::Ignore => exit.log(&format!("daemon: received {}; it keeps running", signal.name())),
                SignalAction::Stop => {
                    exit.log(&format!("daemon: received {}; stopping", signal.name()));
                    deadline.get_or_insert_with(|| Instant::now() + limit);
                    // A loop that has ended already is stopping.
                    let _ = inbox.stop();
                }
                SignalAction::ExitNow => {
                    exit.log(&format!("daemon: received {} again; exiting now", signal.name()));
                    return exit.now();
                }
            },
            // A client's `daemon.shutdown` gets the same limit as a signal.
            true = async { asked.wait_for(|asked| *asked).await.is_ok() }, if deadline.is_none() => {
                deadline = Some(Instant::now() + limit);
            }
            () = sleep_until(deadline) => {
                exit.log(&format!(
                    "daemon: didn't stop within {} seconds, as {}; exiting anyway",
                    limit.as_secs_f32(),
                    exit.waiting_for()
                ));
                return exit.now();
            }
        }
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// The real exit: the socket's file goes, since the listener won't close it, and the lock goes with the
/// process. A stop was asked, so the exit counts as a success, and a service manager that restarts the
/// daemon only when it fails leaves it stopped.
struct Ending {
    log: Log,
    socket: Option<PathBuf>,
    progress: Progress,
}

impl Exit for Ending {
    fn log(&self, line: &str) {
        let (written, done) = std_mpsc::channel();
        let (log, line) = (self.log.clone(), line.to_owned());
        let writer = thread::Builder::new().spawn(move || {
            log.write(&line);
            let _ = written.send(());
        });
        if writer.is_ok() {
            let _ = done.recv_timeout(LOG_WAIT);
        }
    }

    fn waiting_for(&self) -> &'static str {
        self.progress.phase().waiting_for()
    }

    fn now(&self) {
        if let Some(socket) = &self.socket {
            let _ = fs::remove_file(socket);
        }
        std::process::exit(0);
    }
}

/// What stops the daemon from outside: SIGTERM and SIGINT. SIGHUP is caught too, so the terminal or
/// application the daemon was started from going away doesn't end it as the default action would.
#[cfg(unix)]
struct StopSignals {
    terminate: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
    hangup: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl StopSignals {
    fn listen() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            terminate: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
            hangup: signal(SignalKind::hangup())?,
        })
    }
}

#[cfg(unix)]
impl Signals for StopSignals {
    async fn recv(&mut self) -> Signal {
        tokio::select! {
            _ = self.terminate.recv() => Signal::Terminate,
            _ = self.interrupt.recv() => Signal::Interrupt,
            _ = self.hangup.recv() => Signal::Hangup,
        }
    }
}

/// What stops the daemon from outside: Ctrl-C, Ctrl-Break, and closing the console it runs in. A daemon
/// started in the background has no console, so for it these never come, and `daemon.shutdown` is the way.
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
}

#[cfg(windows)]
impl Signals for StopSignals {
    async fn recv(&mut self) -> Signal {
        tokio::select! {
            _ = self.interrupt.recv() => Signal::CtrlC,
            _ = self.interrupt_break.recv() => Signal::CtrlBreak,
            _ = self.close.recv() => Signal::ConsoleClosed,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    use hotswap_engine::Responder;
    use hotswap_protocol::request::Request;
    use tokio::sync::mpsc;

    use super::*;

    const LIMIT: Duration = Duration::from_millis(200);

    impl Signals for mpsc::UnboundedReceiver<Signal> {
        async fn recv(&mut self) -> Signal {
            match mpsc::UnboundedReceiver::recv(self).await {
                Some(signal) => signal,
                None => std::future::pending().await,
            }
        }
    }

    /// Records the lines and the exit instead of exiting.
    #[derive(Default)]
    struct Recorded {
        lines: Mutex<Vec<String>>,
        exited: AtomicBool,
    }

    impl Exit for Recorded {
        fn log(&self, line: &str) {
            self.lines.lock().unwrap().push(line.to_owned());
        }

        fn waiting_for(&self) -> &'static str {
            "its loop hadn't stopped"
        }

        fn now(&self) {
            self.exited.store(true, Ordering::Relaxed);
        }
    }

    impl Recorded {
        fn lines(&self) -> Vec<String> {
            self.lines.lock().unwrap().clone()
        }
    }

    fn inbox() -> Inbox {
        let (events, receiver) = hotswap_engine::channel();
        // The engine's ends stay open, as while the daemon runs.
        std::mem::forget(receiver);
        let (inbox, stops) = Inbox::new(events);
        std::mem::forget(stops);
        inbox
    }

    #[tokio::test]
    async fn a_stop_signal_asks_the_engine_to_stop_and_exits_when_the_limit_passes() {
        let inbox = inbox();
        let (send, mut signals) = mpsc::unbounded_channel();
        let exit = Recorded::default();
        send.send(Signal::Terminate).unwrap();

        let started = Instant::now();
        watch(&mut signals, &inbox, &exit, LIMIT).await;

        assert!(*inbox.stop_asked().borrow());
        assert!(exit.exited.load(Ordering::Relaxed));
        assert!(started.elapsed() >= LIMIT);
        assert_eq!(
            exit.lines(),
            [
                "daemon: received SIGTERM; stopping",
                "daemon: didn't stop within 0.2 seconds, as its loop hadn't stopped; exiting anyway",
            ]
        );
    }

    #[tokio::test]
    async fn the_same_signal_again_during_a_stop_exits_at_once() {
        let inbox = inbox();
        let (send, mut signals) = mpsc::unbounded_channel();
        let exit = Recorded::default();
        send.send(Signal::Interrupt).unwrap();
        send.send(Signal::Interrupt).unwrap();

        let started = Instant::now();
        watch(&mut signals, &inbox, &exit, LIMIT).await;

        assert!(exit.exited.load(Ordering::Relaxed));
        assert!(started.elapsed() < LIMIT);
        assert_eq!(
            exit.lines(),
            [
                "daemon: received SIGINT; stopping",
                "daemon: received SIGINT again; exiting now"
            ]
        );
    }

    #[tokio::test]
    async fn a_hangup_is_logged_and_the_daemon_keeps_running() {
        let inbox = inbox();
        let (send, mut signals) = mpsc::unbounded_channel();
        let exit = Recorded::default();
        send.send(Signal::Hangup).unwrap();

        let ran = tokio::time::timeout(LIMIT * 2, watch(&mut signals, &inbox, &exit, LIMIT)).await;

        assert!(ran.is_err(), "the watch ended");
        assert!(!*inbox.stop_asked().borrow());
        assert!(!exit.exited.load(Ordering::Relaxed));
        assert_eq!(exit.lines(), ["daemon: received SIGHUP; it keeps running"]);
    }

    #[tokio::test]
    async fn a_clients_shutdown_request_gets_the_same_limit_as_a_signal() {
        let inbox = inbox();
        let (_send, mut signals) = mpsc::unbounded_channel();
        let exit = Recorded::default();
        let (responder, _answer) = Responder::new();
        inbox.request(Request::DaemonShutdown, responder).unwrap();

        let started = Instant::now();
        watch(&mut signals, &inbox, &exit, LIMIT).await;

        assert!(exit.exited.load(Ordering::Relaxed));
        assert!(started.elapsed() >= LIMIT);
        assert_eq!(exit.lines().len(), 1, "{:?}", exit.lines());
    }
}
