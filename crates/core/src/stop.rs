//! How the daemon stops: what each signal asks of it, and how long each part of a stop may take before
//! the daemon moves on, so a stop always ends within [`LIMIT`] however the daemon was started and whatever
//! its clients are doing.

use jiff::SignedDuration;

/// How long the step under way gets to finish once a stop is asked, together with the events queued
/// before the stop. A step that waits on something that never answers, such as a password-store read
/// held by a prompt nobody sees, is left unfinished after this.
pub const STEP_GRACE: SignedDuration = SignedDuration::from_secs(2);

/// How long answers already sent get to reach their clients once the engine has stopped.
pub const DRAIN: SignedDuration = SignedDuration::from_secs(1);

/// How long work running off the loop, such as a file or password-store read, gets to end before the
/// daemon exits without it.
pub const BACKGROUND: SignedDuration = SignedDuration::from_secs(1);

/// The most a stop may take, from the signal or request to the process's end. Past it, the daemon logs
/// what it was still waiting for and exits anyway. The parts above fit inside it, so this is reached
/// only when the daemon's own thread is stuck.
pub const LIMIT: SignedDuration = SignedDuration::from_secs(5);

/// A signal, or on Windows a console event, that reaches the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// SIGTERM: what `kill` and service managers send.
    Terminate,
    /// SIGINT: Ctrl-C in the daemon's terminal.
    Interrupt,
    /// SIGHUP: the terminal or session the daemon was started from went away.
    Hangup,
    /// Ctrl-C in the daemon's console, on Windows.
    CtrlC,
    /// Ctrl-Break in the daemon's console, on Windows.
    CtrlBreak,
    /// The daemon's console is closing, on Windows.
    ConsoleClosed,
}

impl Signal {
    /// The signal's name, for the log.
    pub fn name(self) -> &'static str {
        match self {
            Signal::Terminate => "SIGTERM",
            Signal::Interrupt => "SIGINT",
            Signal::Hangup => "SIGHUP",
            Signal::CtrlC => "Ctrl-C",
            Signal::CtrlBreak => "Ctrl-Break",
            Signal::ConsoleClosed => "the console closing",
        }
    }
}

/// What the daemon does on a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalAction {
    /// Stop cleanly, within [`LIMIT`].
    Stop,
    /// A stop is under way and the signal came again: exit at once.
    ExitNow,
    /// Keep running.
    Ignore,
}

/// What a signal asks of the daemon. `stopping` says whether a stop is already under way.
///
/// SIGHUP is ignored: the daemon serves every client of the home, so the terminal or application that
/// happened to start it going away is no reason to stop.
pub fn on_signal(signal: Signal, stopping: bool) -> SignalAction {
    match signal {
        Signal::Hangup => SignalAction::Ignore,
        _ if stopping => SignalAction::ExitNow,
        _ => SignalAction::Stop,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_signal_stops_the_daemon_and_the_same_signal_again_exits_at_once() {
        for signal in [
            Signal::Terminate,
            Signal::Interrupt,
            Signal::CtrlC,
            Signal::CtrlBreak,
            Signal::ConsoleClosed,
        ] {
            assert_eq!(on_signal(signal, false), SignalAction::Stop, "{signal:?}");
            assert_eq!(on_signal(signal, true), SignalAction::ExitNow, "{signal:?}");
        }
    }

    #[test]
    fn a_hangup_never_stops_the_daemon() {
        assert_eq!(on_signal(Signal::Hangup, false), SignalAction::Ignore);
        assert_eq!(on_signal(Signal::Hangup, true), SignalAction::Ignore);
    }

    #[test]
    fn every_part_of_a_stop_fits_inside_the_limit_with_room_to_spare() {
        let parts = STEP_GRACE + DRAIN + BACKGROUND;
        assert!(parts < LIMIT, "{parts:?} doesn't fit in {LIMIT:?}");
    }
}
