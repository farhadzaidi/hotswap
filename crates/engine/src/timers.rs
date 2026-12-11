//! Work the engine set for later. The loop sleeps until the earliest one is due, so a wait never holds
//! it, and a timer can carry a responder that is answered when it fires.

use std::collections::BTreeMap;

use hotswap_core::model::{App, SessionId, ThreadId};
use hotswap_core::remote::attach::TerminalKey;
use hotswap_core::switching::wait::LimitHit;
use jiff::Timestamp;

use crate::api::Responder;
use crate::autoswap::hook::Waiter;
use crate::autoswap::wake::HeldWake;

/// What to do when a timer fires.
#[derive(Debug)]
pub(crate) enum Timer {
    /// Read the app's login once a burst of file writes has settled.
    LoginChanged(App),
    /// Try again to confirm the account a sign-in just made, then answer the command.
    ConfirmSignIn {
        app: App,
        tries_left: u8,
        responder: Responder,
    },
    /// End a sign-in that wasn't finished in time.
    SignInExpires { sign_in: String },
    /// Wake a session's client once the settle time after the last switch has passed.
    Wake(HeldWake),
    /// Continue a Codex thread that stopped at a usage limit, once Codex's daemon has restarted.
    ContinueThread { thread: ThreadId },
    /// Decide again for a session that waits for the first account back.
    WaitEnd {
        session: SessionId,
        waiter: Waiter,
        hit: LimitHit,
        /// When the wait ends at the latest; it decides earlier when the app's login changes.
        until: Timestamp,
    },
    /// An entry changes by time alone now, such as a window that resets. Set only while a client
    /// subscribes; the events go out as after any step.
    EntriesChange,
    /// Check the orchestrator, once a minute while it should run.
    OrchestratorCheck,
    /// Check Claude Code's background processes, every 15 seconds while the orchestrator should run.
    ClaudeProcessesCheck,
    /// Refresh the remote config's mirror, once the daemon has started while remote is set up.
    RefreshMirror,
    /// End the attach queued for a terminal at `at`, unless a newer one replaced it.
    AttachEnds { key: TerminalKey, at: Timestamp },
}

/// Timers in the order they are due. Timers due at the same time run in the order they were set.
#[derive(Debug, Default)]
pub(crate) struct Timers {
    queue: BTreeMap<(Timestamp, u64), Timer>,
    next_id: u64,
}

impl Timers {
    pub(crate) fn add(&mut self, at: Timestamp, timer: Timer) {
        self.queue.insert((at, self.next_id), timer);
        self.next_id += 1;
    }

    pub(crate) fn next_at(&self) -> Option<Timestamp> {
        self.queue.first_key_value().map(|(&(at, _), _)| at)
    }

    /// The earliest timer, if it is due at `now`.
    pub(crate) fn pop_due(&mut self, now: Timestamp) -> Option<Timer> {
        let entry = self.queue.first_entry()?;
        (entry.key().0 <= now).then(|| entry.remove())
    }

    pub(crate) fn any(&self, matches: impl Fn(&Timer) -> bool) -> bool {
        self.queue.values().any(matches)
    }

    /// Whether a timer that matches is due by `at`.
    pub(crate) fn any_by(&self, at: Timestamp, matches: impl Fn(&Timer) -> bool) -> bool {
        self.queue.iter().any(|(&(due, _), timer)| due <= at && matches(timer))
    }

    /// Removes the timers that match, in due order.
    pub(crate) fn take(&mut self, matches: impl Fn(&Timer) -> bool) -> Vec<Timer> {
        self.queue
            .extract_if(.., |_, timer| matches(timer))
            .map(|(_, timer)| timer)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::UNIX_EPOCH + SignedDuration::from_secs(seconds)
    }

    #[test]
    fn timers_fire_in_due_order_and_only_once_due() {
        let mut timers = Timers::default();
        timers.add(at(5), Timer::LoginChanged(App::Codex));
        timers.add(at(2), Timer::LoginChanged(App::ClaudeCode));
        assert_eq!(timers.next_at(), Some(at(2)));
        assert!(timers.pop_due(at(1)).is_none());
        assert!(matches!(
            timers.pop_due(at(5)),
            Some(Timer::LoginChanged(App::ClaudeCode))
        ));
        assert!(matches!(timers.pop_due(at(5)), Some(Timer::LoginChanged(App::Codex))));
        assert!(timers.pop_due(at(5)).is_none());
    }

    #[test]
    fn taking_timers_leaves_the_rest_in_place() {
        let mut timers = Timers::default();
        timers.add(at(1), Timer::LoginChanged(App::Codex));
        timers.add(at(2), Timer::LoginChanged(App::ClaudeCode));
        let taken = timers.take(|timer| matches!(timer, Timer::LoginChanged(App::Codex)));
        assert!(matches!(taken[..], [Timer::LoginChanged(App::Codex)]));
        assert_eq!(timers.next_at(), Some(at(2)));
    }

    #[test]
    fn timers_due_together_fire_in_the_order_they_were_set() {
        let mut timers = Timers::default();
        timers.add(at(1), Timer::LoginChanged(App::Codex));
        timers.add(at(1), Timer::LoginChanged(App::ClaudeCode));
        assert!(matches!(timers.pop_due(at(1)), Some(Timer::LoginChanged(App::Codex))));
    }
}
