//! Conversions between core's types and their twins in the API's contract. The contract has a catch-all
//! for each enum, so a newer daemon or client can name a value this build doesn't know; turning such a
//! value into core's type fails with [`Unknown`].

use hotswap_protocol::accounts as api;
use thiserror::Error;

use crate::model::{App, SignedOutReason};
use crate::usage::resets::{Blocker, Kind};

/// A value from the contract that this build doesn't know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a value this build doesn't know")]
pub struct Unknown;

impl From<App> for api::App {
    fn from(app: App) -> Self {
        match app {
            App::ClaudeCode => api::App::ClaudeCode,
            App::ClaudeDesktop => api::App::ClaudeDesktop,
            App::Codex => api::App::Codex,
        }
    }
}

impl TryFrom<api::App> for App {
    type Error = Unknown;

    fn try_from(app: api::App) -> Result<Self, Unknown> {
        match app {
            api::App::ClaudeCode => Ok(App::ClaudeCode),
            api::App::ClaudeDesktop => Ok(App::ClaudeDesktop),
            api::App::Codex => Ok(App::Codex),
            api::App::Other => Err(Unknown),
        }
    }
}

impl From<SignedOutReason> for api::SignedOutReason {
    fn from(reason: SignedOutReason) -> Self {
        match reason {
            SignedOutReason::Rejected => api::SignedOutReason::Rejected,
            SignedOutReason::Expired => api::SignedOutReason::Expired,
            SignedOutReason::LoggedOut => api::SignedOutReason::LoggedOut,
        }
    }
}

impl TryFrom<api::SignedOutReason> for SignedOutReason {
    type Error = Unknown;

    fn try_from(reason: api::SignedOutReason) -> Result<Self, Unknown> {
        match reason {
            api::SignedOutReason::Rejected => Ok(SignedOutReason::Rejected),
            api::SignedOutReason::Expired => Ok(SignedOutReason::Expired),
            api::SignedOutReason::LoggedOut => Ok(SignedOutReason::LoggedOut),
            api::SignedOutReason::Other => Err(Unknown),
        }
    }
}

impl From<Kind> for api::ResetKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Full => api::ResetKind::Full,
            Kind::FiveHour => api::ResetKind::FiveHour,
            Kind::Weekly => api::ResetKind::Weekly,
            Kind::Fable => api::ResetKind::Fable,
        }
    }
}

impl TryFrom<api::ResetKind> for Kind {
    type Error = Unknown;

    fn try_from(kind: api::ResetKind) -> Result<Self, Unknown> {
        match kind {
            api::ResetKind::Full => Ok(Kind::Full),
            api::ResetKind::FiveHour => Ok(Kind::FiveHour),
            api::ResetKind::Weekly => Ok(Kind::Weekly),
            api::ResetKind::Fable => Ok(Kind::Fable),
            api::ResetKind::Other => Err(Unknown),
        }
    }
}

/// The contract's reasons are what a client shows, so a blocker it has no word for shows as the general one.
impl From<Blocker> for api::UnusableReason {
    fn from(blocker: Blocker) -> Self {
        match blocker {
            Blocker::Cooldown => api::UnusableReason::Cooldown,
            Blocker::BlockedWeekly => api::UnusableReason::BlockedWeekly,
            Blocker::NeedsLimit => api::UnusableReason::NeedsLimit,
            Blocker::NotApplicable => api::UnusableReason::NotApplicable,
            Blocker::Other => api::UnusableReason::NotUsableNow,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_app_comes_back_from_the_contract_as_itself() {
        for app in App::ALL {
            assert_eq!(App::try_from(api::App::from(app)), Ok(app));
        }
    }

    #[test]
    fn every_signed_out_reason_comes_back_from_the_contract_as_itself() {
        for reason in [
            SignedOutReason::Rejected,
            SignedOutReason::Expired,
            SignedOutReason::LoggedOut,
        ] {
            assert_eq!(
                SignedOutReason::try_from(api::SignedOutReason::from(reason)),
                Ok(reason)
            );
        }
    }

    #[test]
    fn every_reset_kind_comes_back_from_the_contract_as_itself() {
        for kind in [Kind::Full, Kind::FiveHour, Kind::Weekly, Kind::Fable] {
            assert_eq!(Kind::try_from(api::ResetKind::from(kind)), Ok(kind));
        }
    }

    #[test]
    fn a_value_from_a_newer_daemon_is_unknown() {
        assert_eq!(App::try_from(api::App::Other), Err(Unknown));
        assert_eq!(SignedOutReason::try_from(api::SignedOutReason::Other), Err(Unknown));
        assert_eq!(Kind::try_from(api::ResetKind::Other), Err(Unknown));
    }

    #[test]
    fn a_blocker_without_a_word_of_its_own_is_not_usable_now() {
        assert_eq!(
            api::UnusableReason::from(Blocker::Other),
            api::UnusableReason::NotUsableNow
        );
        assert_eq!(
            api::UnusableReason::from(Blocker::Cooldown),
            api::UnusableReason::Cooldown
        );
    }
}
