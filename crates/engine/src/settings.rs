//! The handlers for the commands that change the settings, answering in the engine's own terms.

use hotswap_core::model::App;
use hotswap_core::refusal::Refusal;
use hotswap_core::settings::EarlySwitch;

use crate::answer::Answer;
use crate::engine::{Engine, EngineError};
use crate::ports::{Ports, StoreFile};

impl<P: Ports> Engine<P> {
    /// Makes a change to the settings and saves it before it takes effect. A change that is refused or
    /// can't be saved is undone, so the daemon never runs on settings a restart would lose.
    pub(crate) fn change_settings<E: From<EngineError>>(
        &mut self,
        change: impl FnOnce(&mut Self) -> Result<Answer, E>,
    ) -> Result<Answer, E> {
        let before = self.settings.clone();
        let result = change(self).and_then(|answer| {
            self.save(StoreFile::Settings)?;
            Ok(answer)
        });
        match result {
            Ok(_) => self.auto_swap_changed(),
            Err(_) => self.settings = before,
        }
        result
    }

    pub(crate) fn set_auto_swap_default(&mut self, on: bool) -> Answer {
        self.settings.auto_swap = on;
        Answer::Settings
    }

    /// Sets one app's auto-swap, or with `None` has it follow the default.
    pub(crate) fn set_app_auto_swap(&mut self, app: App, on: Option<bool>) -> Result<Answer, EngineError> {
        self.settings.set_auto_swap(app, on).map_err(Refusal::Setting)?;
        Ok(Answer::Settings)
    }

    pub(crate) fn set_debug_log(&mut self, log: bool) {
        self.settings.debug.log = log;
    }

    /// Sets the early-switch override, or with `None` returns to the default. A value that breaks a rule is
    /// refused, and `change_settings` undoes it.
    pub(crate) fn set_early_switch(&mut self, early_switch: Option<EarlySwitch>) -> Result<Answer, EngineError> {
        self.settings.debug.early_switch = early_switch;
        self.settings.validate().map_err(Refusal::Setting)?;
        Ok(Answer::Settings)
    }
}
