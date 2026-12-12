//! A banked reset was spent: an account has room again, and the engine follows up as when an account comes
//! back, while auto-swap is on. The app moves off an active account that is out or near its limit, as a turn
//! end's check would; the sessions waiting for an account end their waits now; and Codex threads that stopped
//! at a limit continue. Waits and continuations still go out through their own timers, so their checks apply
//! as they always do.

use std::collections::BTreeMap;

use hotswap_core::model::{AccountKey, App};
use hotswap_core::switching::pick::EarlyReason;
use hotswap_core::switching::reset::{self, AfterSpend, SpentInput};

use crate::accounts::switch::Target;
use crate::answer::{AfterSpent, RoomBack};
use crate::engine::Engine;
use crate::notice::Trigger;
use crate::ports::Ports;

impl<P: Ports> Engine<P> {
    /// Follows up a reset spent on `spent`, and says what followed.
    pub(crate) async fn room_back(&mut self, app: App, spent: &AccountKey) -> RoomBack {
        let now = self.now();
        self.state.app_mut(app).last_reset = Some(now);
        let active = self.move_to_room(app, spent).await;
        if matches!(active, AfterSpent::AutoSwapOff { .. }) {
            return RoomBack {
                active,
                waits_ended: 0,
                threads_continuing: 0,
            };
        }
        let waits_ended = self.end_waits_now(app);
        let threads_continuing = self.continue_stalled_threads(app);
        RoomBack {
            active,
            waits_ended,
            threads_continuing,
        }
    }

    /// Checks the app's active account as a turn end's check would, and switches off it when it is out or
    /// near its limit.
    async fn move_to_room(&mut self, app: App, spent: &AccountKey) -> AfterSpent {
        let auto_swap = self.settings.auto_swap(app);
        let threshold = self.settings.early_switch();
        let active = self.active(app).await;
        let Some(key) = active.key().cloned() else {
            return if auto_swap {
                AfterSpent::Banked { on: None }
            } else {
                AfterSpent::AutoSwapOff { on: None }
            };
        };
        if !auto_swap {
            return AfterSpent::AutoSwapOff { on: Some(key) };
        }
        let actives = BTreeMap::from([(app, active)]);
        let mut reads = self.read_usage(vec![(app, key.clone())], &actives, false).await;
        let current = self.candidates(app, &reads).into_iter().find(|login| login.key == key);
        if reset::reads_others(auto_swap, current.as_ref(), threshold, self.now()) {
            let others = self
                .usage_targets(app)
                .into_iter()
                .filter(|(_, other)| other != &key)
                .collect();
            reads.extend(self.read_usage(others, &actives, false).await);
        }
        let candidates = self.candidates(app, &reads);
        let input = SpentInput {
            auto_swap,
            logins: &candidates,
            active: Some(&key),
            threshold,
            now: self.now(),
        };
        let (to, reason) = match reset::after_spend(&input) {
            AfterSpend::AutoSwapOff => return AfterSpent::AutoSwapOff { on: Some(key) },
            AfterSpend::Stay if &key == spent => return AfterSpent::AlreadyOn,
            AfterSpend::Stay => return AfterSpent::Banked { on: Some(key) },
            AfterSpend::StayOut => return AfterSpent::StayedOut { on: key },
            AfterSpend::Switch(switch) => (switch.to.key.clone(), switch.reason),
        };
        let why = format!("a reset was spent on {}, and {reason}", self.label(app, spent));
        match self
            .switch(app, Target::Saved(to.clone()), Trigger::Command, &why)
            .await
        {
            Ok(switched) => AfterSpent::Switched {
                from: switched.from,
                to,
                active_out: reason == EarlyReason::ActiveOut,
                warnings: switched.warnings,
            },
            Err(error) => {
                let message = self.describe(&error);
                self.log(&format!("{app}: the switch after a spent reset failed: {message}"));
                AfterSpent::SwitchFailed { on: key, to, message }
            }
        }
    }
}
