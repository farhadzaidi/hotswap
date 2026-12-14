//! How hotswap judges the answers of the Anthropic and OpenAI services: what counts as a rejection, what
//! is worth another try, and how long a rate limit lasts.

use jiff::{SignedDuration, Timestamp};
use thiserror::Error;

use crate::time::shift;
use crate::usage::{UsageRead, UsageReport};

/// How long hotswap leaves a login alone after a rate limit that didn't say for how long.
const DEFAULT_RETRY_AFTER: SignedDuration = SignedDuration::from_secs(300);

/// The pause before the one extra try of a failed usage call.
pub const USAGE_RETRY_DELAY: SignedDuration = SignedDuration::from_secs(2);

/// The pauses between tries of a profile call that couldn't reach the service: three tries in all.
pub const PROFILE_RETRY_DELAYS: [SignedDuration; 2] = [SignedDuration::from_millis(500), SignedDuration::from_secs(1)];

/// The HTTP statuses hotswap tells apart, and the ones its fake services answer.
pub mod status {
    pub const OK: u16 = 200;
    pub const BAD_REQUEST: u16 = 400;
    pub const UNAUTHORIZED: u16 = 401;
    pub const FORBIDDEN: u16 = 403;
    pub const NOT_FOUND: u16 = 404;
    pub const TOO_MANY_REQUESTS: u16 = 429;
    pub const INTERNAL_SERVER_ERROR: u16 = 500;
}

/// How a call to a service failed. Adapters report it; the rules below say what it means.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CallError {
    #[error("the service answered {0}")]
    Status(u16),
    #[error("the service is rate-limiting this login")]
    RateLimited { retry_after: Option<SignedDuration> },
    #[error("the call timed out")]
    Timeout,
    #[error("couldn't reach the service: {0}")]
    Network(String),
    #[error("couldn't read the service's answer: {0}")]
    BadAnswer(String),
}

impl CallError {
    /// The service refused the token.
    pub fn is_rejection(&self) -> bool {
        matches!(self, CallError::Status(status::UNAUTHORIZED | status::FORBIDDEN))
    }
}

/// What a usage call's result means: the windows, a rate limit until a time, a rejected login (signed
/// out), or unknown.
pub fn usage_read(result: Result<UsageReport, CallError>, now: Timestamp) -> UsageRead {
    match result {
        Ok(report) => UsageRead::Limits(report),
        Err(CallError::RateLimited { retry_after }) => {
            UsageRead::RateLimitedUntil(shift(now, retry_after.unwrap_or(DEFAULT_RETRY_AFTER)))
        }
        Err(error) if error.is_rejection() => UsageRead::Rejected,
        Err(_) => UsageRead::Unknown,
    }
}

/// Whether a failed usage call gets one more try. A rejection or a rate limit won't change in two
/// seconds; a timeout, a network error, or another failed answer might.
pub fn retries_usage(error: &CallError) -> bool {
    !error.is_rejection() && !matches!(error, CallError::RateLimited { .. })
}

/// Whether a failed renewal means the login has expired. A rate limit, a server error, or a network
/// failure is temporary and changes nothing.
pub fn renewal_rejected(error: &CallError) -> bool {
    matches!(
        error,
        CallError::Status(status::BAD_REQUEST | status::UNAUTHORIZED | status::FORBIDDEN)
    )
}

/// Whether a failed renewal may still have ended the old tokens: the service answered success, so it may
/// have issued new tokens in their place, but hotswap couldn't read them.
pub fn renewal_may_have_ended_tokens(error: &CallError) -> bool {
    matches!(error, CallError::BadAnswer(_))
}

/// Whether a failed profile call is worth another try: only when the service couldn't be reached. A
/// rejected token means the account is unknown.
pub fn retries_profile(error: &CallError) -> bool {
    matches!(error, CallError::Timeout | CallError::Network(_))
}

/// How a request to spend a banked reset failed. It is never tried again: a second request could spend a
/// second reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendFailure {
    /// The service refused the login, so nothing was spent.
    Rejected,
    /// The service asked hotswap to wait, so nothing was spent.
    RateLimited,
    /// No answer says what happened, so the reset may have been spent.
    Unsure,
}

pub fn spend_failure(error: &CallError) -> SpendFailure {
    match error {
        error if error.is_rejection() => SpendFailure::Rejected,
        CallError::RateLimited { .. } | CallError::Status(status::TOO_MANY_REQUESTS) => SpendFailure::RateLimited,
        _ => SpendFailure::Unsure,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{now, usage};

    fn network() -> CallError {
        CallError::Network("connection refused".into())
    }

    #[test]
    fn limits_read_as_the_windows() {
        let report = UsageReport {
            usage: usage(10.0, 20.0),
            ..UsageReport::default()
        };
        assert_eq!(usage_read(Ok(report.clone()), now()), UsageRead::Limits(report));
    }

    #[test]
    fn a_spend_is_known_not_to_have_happened_only_when_refused_or_rate_limited() {
        assert_eq!(spend_failure(&CallError::Status(401)), SpendFailure::Rejected);
        assert_eq!(spend_failure(&CallError::Status(403)), SpendFailure::Rejected);
        assert_eq!(
            spend_failure(&CallError::RateLimited { retry_after: None }),
            SpendFailure::RateLimited
        );
        for error in [
            CallError::Status(500),
            CallError::Timeout,
            network(),
            CallError::BadAnswer("x".into()),
        ] {
            assert_eq!(spend_failure(&error), SpendFailure::Unsure, "{error:?}");
        }
    }

    #[test]
    fn a_rate_limit_lasts_as_long_as_the_service_says() {
        let read = usage_read(
            Err(CallError::RateLimited {
                retry_after: Some(SignedDuration::from_secs(60)),
            }),
            now(),
        );
        assert_eq!(read, UsageRead::RateLimitedUntil(now() + SignedDuration::from_secs(60)));
    }

    #[test]
    fn a_rate_limit_without_a_retry_after_lasts_five_minutes() {
        let read = usage_read(Err(CallError::RateLimited { retry_after: None }), now());
        assert_eq!(read, UsageRead::RateLimitedUntil(now() + SignedDuration::from_mins(5)));
    }

    #[test]
    fn a_401_or_403_means_the_login_is_rejected() {
        for status in [401, 403] {
            assert_eq!(usage_read(Err(CallError::Status(status)), now()), UsageRead::Rejected);
        }
    }

    #[test]
    fn other_failures_read_as_unknown() {
        for error in [
            CallError::Status(500),
            CallError::Timeout,
            network(),
            CallError::BadAnswer("x".into()),
        ] {
            assert_eq!(usage_read(Err(error), now()), UsageRead::Unknown);
        }
    }

    #[test]
    fn usage_retries_timeouts_network_errors_and_other_statuses_only() {
        assert!(retries_usage(&CallError::Timeout));
        assert!(retries_usage(&network()));
        assert!(retries_usage(&CallError::Status(502)));
        assert!(!retries_usage(&CallError::Status(401)));
        assert!(!retries_usage(&CallError::Status(403)));
        assert!(!retries_usage(&CallError::RateLimited { retry_after: None }));
    }

    #[test]
    fn a_renewal_refused_with_400_401_or_403_means_the_login_expired() {
        for status in [400, 401, 403] {
            assert!(renewal_rejected(&CallError::Status(status)));
        }
    }

    #[test]
    fn a_renewal_that_fails_otherwise_is_temporary() {
        for error in [
            CallError::Status(429),
            CallError::Status(500),
            CallError::RateLimited { retry_after: None },
            CallError::Timeout,
            network(),
        ] {
            assert!(!renewal_rejected(&error));
        }
    }

    #[test]
    fn only_an_unreadable_success_answer_may_have_ended_the_old_tokens() {
        assert!(renewal_may_have_ended_tokens(&CallError::BadAnswer("x".into())));
        for error in [
            CallError::Status(400),
            CallError::Status(500),
            CallError::RateLimited { retry_after: None },
            CallError::Timeout,
            network(),
        ] {
            assert!(!renewal_may_have_ended_tokens(&error), "{error:?}");
        }
    }

    #[test]
    fn a_profile_call_retries_only_when_the_service_is_unreachable() {
        assert!(retries_profile(&CallError::Timeout));
        assert!(retries_profile(&network()));
        assert!(!retries_profile(&CallError::Status(401)));
        assert!(!retries_profile(&CallError::Status(500)));
    }
}
