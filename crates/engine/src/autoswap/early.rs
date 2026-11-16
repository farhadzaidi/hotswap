//! The check at a turn end: move off an account near or at its limit before a turn fails there. A failed
//! Claude Code turn can hold the session in its rate-limit menu, and a Codex turn that reached a limit
//! leaves its thread stopped.

use std::collections::BTreeMap;

use hotswap_core::model::App;
use hotswap_core::switching::pick::{self, CheckInput, CheckRead, UsageSign};
use hotswap_core::usage::cache::Read;

use crate::accounts::switch::Target;
use crate::engine::Engine;
use crate::notice::Trigger;
use crate::ports::Ports;

impl<P: Ports> Engine<P> {
    /// Runs the turn-end check when it is due: at most once per spacing across every session of the app,
    /// because the usage endpoint rate-limits each login after a few calls, or at once with a fresh read
    /// when the turn reached a limit or was told it nears one. It reads the active account, and the others
    /// only when the active one is out or at the early-switch percentage.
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
        let Some(read) = pick::turn_end_check(&input) else {
            return;
        };
        self.state.app_mut(app).last_early_check = Some(now);
        let limit_reached = sign == UsageSign::Limit;
        let check = if limit_reached { "limit check" } else { "early check" };
        let active = self.active(app).await;
        let Some(key) = active.key().cloned() else {
            return self.debug(|| format!("{app}: {check} skipped: the active account is unknown"));
        };
        let label = self.label(app, &key);
        let actives = BTreeMap::from([(app, active)]);
        let mut reads = self
            .read_usage(vec![(app, key.clone())], &actives, read == CheckRead::Fresh)
            .await;
        let Some(usage) = reads.get(&(app, key.clone())).and_then(Read::usage) else {
            return self.debug(|| format!("{app}: {check}: usage for {label} is unknown"));
        };
        if !pick::early_reads_others(&usage, threshold, self.now()) {
            let line = format!("{app}: {check}: {label} has room ({usage})");
            if sign == UsageSign::Ordinary {
                self.debug(|| line);
            } else {
                self.log(&line);
            }
            return;
        }
        let others = self
            .usage_targets(app)
            .into_iter()
            .filter(|(_, other)| other != &key)
            .collect();
        reads.extend(self.read_usage(others, &actives, false).await);
        let candidates = self.candidates(app, &reads);
        let Some(early) = pick::early(&candidates, &key, threshold, self.now()) else {
            return self.log(&format!(
                "{app}: {check}: {label} is at {usage}, and no other account is better"
            ));
        };
        let (to, reason) = (early.to.key.clone(), early.reason);
        let (trigger, why) = if limit_reached {
            (Trigger::UsageLimit, "limit hit")
        } else {
            (Trigger::EarlySwitch, "early switch")
        };
        if let Err(error) = self
            .switch(app, Target::Saved(to), trigger, &format!("{why}, {reason}"))
            .await
        {
            let error = self.describe(&error);
            self.log(&format!("{app}: the {why} switch failed: {error}"));
        }
    }
}
