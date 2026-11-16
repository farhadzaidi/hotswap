//! The handlers for the commands that change the settings, answering in the engine's own terms.

use hotswap_core::model::App;
use hotswap_core::refusal::Refusal;
use hotswap_core::settings::EarlySwitch;

use crate::answer::Answer;
use crate::engine::{Engine, EngineError};
use crate::ports::Ports;

impl<P: Ports> Engine<P> {
    pub(crate) fn set_auto_swap_default(&mut self, on: bool) -> Answer {
        self.settings.auto_swap = on;
        self.auto_swap_changed();
        Answer::Settings
    }

    /// Sets one app's auto-swap, or with `None` has it follow the default.
    pub(crate) fn set_app_auto_swap(&mut self, app: App, on: Option<bool>) -> Result<Answer, EngineError> {
        self.settings.set_auto_swap(app, on).map_err(Refusal::Setting)?;
        self.auto_swap_changed();
        Ok(Answer::Settings)
    }

    pub(crate) fn set_debug_log(&mut self, log: bool) {
        self.settings.debug.log = log;
    }

    /// Sets the early-switch override, or with `None` returns to the default. A value that breaks a rule
    /// changes nothing.
    pub(crate) fn set_early_switch(&mut self, early_switch: Option<EarlySwitch>) -> Result<Answer, EngineError> {
        let before = std::mem::replace(&mut self.settings.debug.early_switch, early_switch);
        if let Err(error) = self.settings.validate() {
            self.settings.debug.early_switch = before;
            return Err(Refusal::Setting(error).into());
        }
        Ok(Answer::Settings)
    }
}
