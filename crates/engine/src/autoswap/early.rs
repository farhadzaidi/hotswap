//! The check at a turn end, or on any fresh reading of the active account: move off an account near or at
//! its limit before a turn fails there. A failed Claude Code turn can hold the session in its rate-limit
//! menu, and a Codex turn that reached a limit leaves its thread stopped.

use std::collections::BTreeMap;

use hotswap_core::model::{AccountKey, App};
use hotswap_core::switching::pick::{self, CheckInput, UsageSign};
use hotswap_core::usage::cache::Read;

use crate::accounts::switch::Target;
use crate::engine::Engine;
use crate::notice::Trigger;
use crate::ports::Ports;
use crate::timers::Timer;

impl<P: Ports> Engine<P> {
    /// A read just got the app's usage for `key` from the service. When that is the active account and
    /// auto-swap is on, the check runs on it in a step of its own, after the step that read it has
    /// answered, so a list's reply is never held up and no handler runs inside another. One check stands
    /// per app, so readings in quick succession are checked once.
    pub(crate) fn fresh_reading(&mut self, app: App, key: &AccountKey) {
        if !self.settings.auto_swap(app) || self.state.app(app).last_active.as_ref() != Some(key) {
            return;
        }
        if self.timers.any(|timer| fresh_reading_of(timer, app)) {
            return;
        }
        self.timers
            .add(self.now(), Timer::FreshReading { app, key: key.clone() });
    }

    /// A step that decides on the reading it took itself, such as the turn-end check, leaves nothing for a
    /// later check to decide.
    pub(crate) fn decided_on_reading(&mut self, app: App) {
        self.timers.take(|timer| fresh_reading_of(timer, app));
    }

    /// Checks the active account on a fresh reading of it, unless a switch since moved the app off it: the
    /// reading then says nothing of the account in use, and reading that one would be a call of its own.
    pub(crate) async fn check_fresh_reading(&mut self, app: App, key: &AccountKey) {
        if self.state.app(app).last_active.as_ref() != Some(key) {
            return self.debug(|| format!("{app}: the account read is no longer active, so nothing is checked"));
        }
        self.turn_end_check(app, UsageSign::FreshReading).await;
    }

    /// Runs the turn-end check when it is due: at most once per spacing across every session of the app,
    /// because the usage endpoint rate-limits each login after a few calls, or at once with a fresh read
    /// when the turn reached a limit or was told it nears one, or at once on a fresh reading another step
    /// took. It reads the active account, and the others only when the active one is out or at the
    /// early-switch percentage.
    pub(super) async fn turn_end_check(&mut self, app: App, sign: UsageSign) {
        let threshold = self.settings.early_switch();
        let now = self.now();
        let input = CheckInput {
            auto_swap: self.settings.auto_swap(app),
            saved_logins: self.state.logins(app).count(),
            threshold,
            sign,
            last_check: self.state.app(app).last_early_check,
            spacing: self.settings.early_check_spacing(),
            now,
        };
        let Some(freshness) = pick::turn_end_check(&input) else {
            return;
        };
        self.state.app_mut(app).last_early_check = Some(now);
        let limit_reached = sign == UsageSign::Limit;
        let check = if limit_reached { "limit check" } else { "early check" };
        let active = self.refresh_active(app).await;
        let Some(key) = active.key().cloned() else {
            return self.debug(|| format!("{app}: {check} skipped: the active account is unknown"));
        };
        let label = self.label(app, &key);
        let actives = BTreeMap::from([(app, active)]);
        let mut reads = self.read_usage(vec![(app, key.clone())], &actives, freshness).await;
        self.decided_on_reading(app);
        let Some(usage) = reads.get(&(app, key.clone())).and_then(Read::usage) else {
            return self.debug(|| format!("{app}: {check}: usage for {label} is unknown"));
        };
        // Ordinary checks run often, and one on a reading taken for something else runs at every list, so they
        // log only in detail unless they switch.
        let quiet = matches!(sign, UsageSign::Ordinary | UsageSign::FreshReading);
        if !pick::early_reads_others(&usage, threshold, self.now()) {
            let line = format!("{app}: {check}: {label} has room ({usage})");
            if quiet {
                self.debug(|| line);
            } else {
                self.log(&line);
            }
            return;
        }
        let (others, runs) = self.read_others(app, &key, &actives).await;
        reads.extend(others);
        let candidates = self.candidates(app, &reads);
        let Some(early) = pick::early(&candidates, &key, threshold, self.now()) else {
            let line = format!("{app}: {check}: {label} is at {usage}, and no other account is better");
            if sign == UsageSign::FreshReading {
                self.debug(|| line);
            } else {
                self.log(&line);
            }
            return;
        };
        let (to, reason) = (early.to.key.clone(), early.reason);
        let (trigger, why) = if limit_reached {
            (Trigger::UsageLimit, "limit hit")
        } else {
            (Trigger::EarlySwitch, "early switch")
        };
        if let Err(error) = self
            .switch(runs, Target::Saved(to), trigger, &format!("{why}, {reason}"))
            .await
        {
            let error = self.describe(&error);
            self.log(&format!("{app}: the {why} switch failed: {error}"));
        }
    }
}

fn fresh_reading_of(timer: &Timer, app: App) -> bool {
    matches!(timer, Timer::FreshReading { app: read, .. } if *read == app)
}
