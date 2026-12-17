//! A handler's answer as the API's result.

use hotswap_core::model::{AccountKey, App};
use hotswap_core::output::messages::{self, OutFollowUp};
use hotswap_core::settings::EarlySwitch;
use hotswap_core::switching::Restore;
use hotswap_core::switching::new_login::StayReason;
use hotswap_core::switching::pick::Why;
use hotswap_protocol::accounts as api;
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::session as api_session;
use hotswap_protocol::settings as api_settings;
use hotswap_protocol::sign_in as api_sign_in;

use crate::answer::{AfterOut, AfterSpent, Answer, DoneReason, OutAtSignIn, SignInStep, Spent, Used};
use crate::engine::{Engine, EngineError};
use crate::ports::{Clock, Ports};

impl<P: Ports> Engine<P> {
    /// The result for an answer, with each account's entry as it is now.
    pub(super) fn outcome(&self, answer: Answer) -> Result<Outcome, EngineError> {
        Ok(match answer {
            Answer::Used(used) => self.used(used)?,
            Answer::Renamed { app, key, old } => Outcome::Renamed {
                app: app.into(),
                old_name: old.to_string(),
                account: self.entry(app, &key)?,
            },
            Answer::Removed { app, key, name } => Outcome::Removed {
                app: app.into(),
                account: api::AccountId {
                    key: key.to_string(),
                    name: name.to_string(),
                },
            },
            Answer::ResetSpent(spent) => self.reset_spent(spent)?,
            Answer::Verified(keys) => Outcome::Verified {
                misfiled: keys
                    .iter()
                    .filter_map(|key| self.account_id(App::ClaudeCode, key))
                    .map(|account| api::Misfiled {
                        app: api::App::ClaudeCode,
                        account,
                    })
                    .collect(),
            },
            Answer::Settings => Outcome::Settings {
                settings: self.settings_view(),
            },
            Answer::SignInStarted(started) => Outcome::SignInStarted {
                sign_in: started.id,
                app: started.app.into(),
                expires_at: started.expires_at.into(),
                step: sign_in_step(started.step),
                warnings: api_warnings(started.app, &started.warnings),
            },
            Answer::SignedIn {
                app,
                key,
                new_account,
                warnings,
                out,
            } => Outcome::SignedIn {
                app: app.into(),
                account: self.entry(app, &key)?,
                new_account,
                warnings: api_warnings(app, &warnings),
                out: out.map(|out| self.signed_in_out(app, out)).transpose()?,
            },
            Answer::SignInUnconfirmed(app) => Outcome::SignInUnconfirmed { app: app.into() },
            Answer::SignInCancelled => Outcome::SignInCancelled,
            Answer::ShuttingDown => Outcome::ShuttingDown,
            Answer::Continue {
                app,
                message,
                account,
                switched,
                restart,
            } => Outcome::Continue {
                message,
                account: self
                    .account_id(app, &account)
                    .ok_or_else(|| EngineError::missing("find the active account"))?,
                switched,
                restart,
            },
            Answer::Done(reason) => Outcome::Done {
                reason: done_reason(reason),
            },
        })
    }

    /// A spend, with the account's entry as it is now and what followed.
    fn reset_spent(&self, spent: Spent) -> Result<Outcome, EngineError> {
        let Spent {
            app,
            key,
            id,
            kind,
            cleared,
            windows_reset,
            room_back,
        } = spent;
        Ok(Outcome::ResetSpent {
            app: app.into(),
            account: self.entry(app, &key)?,
            reset: api::SpentReset { id, kind: kind.into() },
            cleared,
            windows_reset,
            active: self.after_reset(app, room_back.active)?,
            waits_ended: count(room_back.waits_ended),
            threads_continuing: count(room_back.threads_continuing),
        })
    }

    /// A sign-in to an account that is out, with what auto-swap did and the message that says so.
    fn signed_in_out(&self, app: App, out: OutAtSignIn) -> Result<api_sign_in::SignedInOut, EngineError> {
        use api_sign_in::AfterSignedInOut as Then;
        let label = self.label(app, &out.key);
        let tz = self.ports.clock().time_zone();
        let now = self.now();
        let message_for = |follow_up| messages::signed_in_out(app, &label, out.back_at, follow_up, now, &tz);
        let (then, message) = match out.then {
            AfterOut::Switched { to, .. } => {
                let to = self
                    .account_id(app, &to)
                    .ok_or_else(|| EngineError::missing("find the account to switch to"))?;
                let message = message_for(OutFollowUp::Switched { to: &to.name });
                (Then::Switched { to }, message)
            }
            AfterOut::Stayed(reason) => {
                let then = match reason {
                    StayReason::AutoSwapOff => Then::AutoSwapOff,
                    StayReason::NoAccountWithRoom => Then::NoAccountWithRoom,
                };
                (then, message_for(OutFollowUp::Stayed(reason)))
            }
            AfterOut::SwitchFailed { message: failure } => {
                let message = message_for(OutFollowUp::SwitchFailed { message: &failure });
                (Then::SwitchFailed { message: failure }, message)
            }
        };
        Ok(api_sign_in::SignedInOut {
            back_at: out.back_at.map(Into::into),
            then,
            message,
        })
    }

    /// What the app's active account did after a spend.
    fn after_reset(&self, app: App, after: AfterSpent) -> Result<api::AfterReset, EngineError> {
        let id = |key: &AccountKey| self.account_id(app, key);
        let target = |key: &AccountKey| id(key).ok_or_else(|| EngineError::missing("find the account to switch to"));
        Ok(match after {
            AfterSpent::AutoSwapOff { on } => api::AfterReset::AutoSwapOff {
                on: on.and_then(|on| id(&on)),
            },
            AfterSpent::AlreadyOn => api::AfterReset::AlreadyOn,
            AfterSpent::Switched {
                from,
                to,
                active_out,
                warnings,
            } => api::AfterReset::Switched {
                from: from.and_then(|from| id(&from)),
                to: target(&to)?,
                active_out,
                warnings: api_warnings(app, &warnings),
            },
            AfterSpent::Banked { on } => api::AfterReset::Banked {
                on: on.and_then(|on| id(&on)),
            },
            AfterSpent::StayedOut { on } => api::AfterReset::StayedOut { on: id(&on) },
            AfterSpent::SwitchFailed { on, to, message } => api::AfterReset::SwitchFailed {
                on: id(&on),
                to: target(&to)?,
                message,
            },
        })
    }

    /// A switch, or none because the app was on the account already.
    fn used(&self, used: Used) -> Result<Outcome, EngineError> {
        Ok(match used {
            Used::Switched {
                app,
                from,
                to,
                picked,
                sessions_stay,
                warnings,
            } => Outcome::Switched {
                app: app.into(),
                from: from.and_then(|from| self.account_id(app, &from)),
                account: self.entry(app, &to)?,
                picked: picked.map(api_picked),
                sessions_stay,
                warnings: api_warnings(app, &warnings),
            },
            Used::AlreadyOn { app, key } => Outcome::AlreadyOn {
                app: app.into(),
                account: self.entry(app, &key)?,
            },
        })
    }

    fn entry(&self, app: App, key: &AccountKey) -> Result<api::AccountEntry, EngineError> {
        self.account_entry(app, key)
            .ok_or_else(|| EngineError::missing("find the account"))
    }

    /// The settings a client may see: no app paths, and no debug endpoints.
    pub(super) fn settings_view(&self) -> api_settings::SettingsView {
        let settings = &self.settings;
        api_settings::SettingsView {
            auto_swap: api_settings::AutoSwapSettings {
                default: settings.auto_swap,
                apps: App::ALL
                    .into_iter()
                    .filter(|app| app.auto_swaps())
                    .map(|app| api_settings::AppAutoSwap {
                        app: app.into(),
                        on: settings.auto_swap(app),
                        follows_default: settings.own_auto_swap(app).is_none(),
                    })
                    .collect(),
            },
            debug: api_settings::DebugSettings {
                log: settings.debug.log,
                early_switch: match settings.debug.early_switch {
                    None => api_settings::EarlySwitch::Default,
                    Some(EarlySwitch::Off) => api_settings::EarlySwitch::Off,
                    Some(EarlySwitch::Percent(percent)) => api_settings::EarlySwitch::Percent { percent },
                },
                overrides: settings.debug.has_overrides(),
            },
        }
    }
}

/// What a switch stopped and couldn't bring back, each with what to do about it.
/// A count as the API carries it. No count of sessions or threads comes near `u32::MAX`.
fn count(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn api_picked(why: Why) -> api::Picked {
    match why {
        Why::MostRoom => api::Picked::MostRoom,
        Why::OnlyOneWithRoom => api::Picked::OnlyOneWithRoom,
        Why::WeeklyResetsFirst => api::Picked::WeeklyResetsFirst,
        Why::NextInLine => api::Picked::NextInLine,
    }
}

fn api_warnings(app: App, restores: &[Restore]) -> Vec<api::Warning> {
    restores
        .iter()
        .map(|&restore| api::Warning {
            code: match restore {
                Restore::Reopen => api::WarningCode::ReopenFailed,
                Restore::RestartDaemon => api::WarningCode::RestartDaemonFailed,
            },
            message: messages::restore_failed(app, restore),
        })
        .collect()
}

fn done_reason(reason: DoneReason) -> api_session::DoneReason {
    match reason {
        DoneReason::RecoveryClosed => api_session::DoneReason::RecoveryClosed,
        DoneReason::NothingToDo => api_session::DoneReason::NothingToDo,
        DoneReason::AutoSwapOff => api_session::DoneReason::AutoSwapOff,
        DoneReason::TooFewAccounts => api_session::DoneReason::TooFewAccounts,
        DoneReason::NoAccountWithRoom => api_session::DoneReason::NoAccountWithRoom,
        DoneReason::NoAccountBack => api_session::DoneReason::NoAccountBack,
        DoneReason::CannotSwitchSafely => api_session::DoneReason::CannotSwitchSafely,
        DoneReason::SwitchFailed => api_session::DoneReason::SwitchFailed,
        DoneReason::WokenRecently => api_session::DoneReason::WokenRecently,
        DoneReason::AccountUnknown => api_session::DoneReason::AccountUnknown,
        DoneReason::SetupProblem => api_session::DoneReason::SetupProblem,
        DoneReason::HandedOff => api_session::DoneReason::HandedOff,
    }
}

fn sign_in_step(step: SignInStep) -> api_sign_in::SignInStep {
    match step {
        SignInStep::Run { program, args, add_env } => api_sign_in::SignInStep::Run(api_sign_in::RunCommand {
            program: program.to_owned(),
            args,
            add_env: add_env
                .into_iter()
                .map(|(name, value)| (name, value.display().to_string()))
                .collect(),
        }),
        SignInStep::InApp => api_sign_in::SignInStep::InApp,
    }
}
