//! A banked reset was spent: the account has room again, and the engine follows up as when an account comes
//! back. The app moves to the account when the one it uses has none, the sessions waiting for an account end
//! their waits now, and Codex threads that stopped at a limit continue. Waits and continuations still go out
//! through their own timers, so their checks apply as they always do.

use std::collections::BTreeMap;

use hotswap_core::model::{AccountKey, App};
use hotswap_core::switching::reset::{self, AfterSpend};

use crate::accounts::switch::Target;
use crate::answer::{AfterSpent, RoomBack};
use crate::engine::Engine;
use crate::notice::Trigger;
use crate::ports::Ports;

impl<P: Ports> Engine<P> {
    /// Follows up a reset spent on `spent`, and says what followed.
    pub(crate) async fn room_back(&mut self, app: App, spent: &AccountKey) -> RoomBack {
        let active = self.move_to_room(app, spent).await;
        let now = self.now();
        self.state.app_mut(app).last_reset = Some(now);
        let waits_ended = self.end_waits_now(app);
        let threads_continuing = self.continue_stalled_threads(app);
        RoomBack {
            active,
            waits_ended,
            threads_continuing,
        }
    }

    /// Switches the app to the account when the account it uses is out, as `use` would.
    async fn move_to_room(&mut self, app: App, spent: &AccountKey) -> AfterSpent {
        let active = self.active(app).await;
        let Some(key) = active.key().cloned() else {
            return AfterSpent::Banked { on: None };
        };
        let reads = if &key == spent {
            BTreeMap::new()
        } else {
            self.read_usage(vec![(app, key.clone())], &BTreeMap::from([(app, active)]), false)
                .await
        };
        let candidates = self.candidates(app, &reads);
        let current = candidates.iter().find(|candidate| candidate.key == key);
        match reset::after_spend(spent, current, self.now()) {
            AfterSpend::AlreadyOn => AfterSpent::AlreadyOn,
            AfterSpend::Stay => AfterSpent::Banked { on: Some(key) },
            AfterSpend::Switch => {
                let why = format!(
                    "{} is out, and a reset was spent on {}",
                    self.label(app, &key),
                    self.label(app, spent)
                );
                match self
                    .switch(app, Target::Saved(spent.clone()), Trigger::Command, &why)
                    .await
                {
                    Ok(switched) => AfterSpent::Switched {
                        from: switched.from,
                        warnings: switched.warnings,
                    },
                    Err(error) => {
                        let message = self.describe(&error);
                        self.log(&format!("{app}: the switch after a spent reset failed: {message}"));
                        AfterSpent::SwitchFailed { on: key, message }
                    }
                }
            }
        }
    }
}
