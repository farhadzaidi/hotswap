//! Fixtures the core's tests share: one fixed time, usage readings, banked resets, switch candidates, and
//! the contract's account entries. A test that depends on a date of its own keeps it.

use jiff::{SignedDuration, Timestamp};

use crate::model::AccountKey;
use crate::switching::pick::Candidate;
use crate::usage::resets::Grant;
use crate::usage::{Usage, Window};

/// The time every test takes as now.
pub(crate) fn now() -> Timestamp {
    "2026-11-07T12:00:00Z".parse().unwrap()
}

/// A time `minutes` from now; negative for the past.
pub(crate) fn in_minutes(minutes: i64) -> Timestamp {
    now() + SignedDuration::from_mins(minutes)
}

pub(crate) fn window(used_percent: f64, resets_in_minutes: i64) -> Window {
    Window {
        used_percent,
        resets_at: Some(in_minutes(resets_in_minutes)),
    }
}

/// Usage with both windows resetting in the future.
pub(crate) fn usage(five_hour: f64, weekly: f64) -> Usage {
    Usage {
        five_hour: Some(window(five_hour, 60)),
        weekly: Some(window(weekly, 3 * 24 * 60)),
    }
}

/// A grant of `count` resets of the service's type, usable now.
pub(crate) fn grant(id: &str, service_type: &str, count: u32) -> Grant {
    Grant {
        id: id.to_owned(),
        service_type: Some(service_type.to_owned()),
        count,
        usable_now: Some(true),
        ..Grant::default()
    }
}

pub(crate) fn blocked(grant: Grant, reason: &str) -> Grant {
    Grant {
        usable_now: Some(false),
        unavailable_reason: Some(reason.to_owned()),
        ..grant
    }
}

pub(crate) fn ending_in(grant: Grant, minutes: i64) -> Grant {
    Grant {
        ends_at: Some(in_minutes(minutes)),
        ..grant
    }
}

pub(crate) fn key(name: &str) -> AccountKey {
    AccountKey::new(name, "org")
}

/// A saved login with this usage, neither reserve nor signed out.
pub(crate) fn login(name: &str, five_hour: f64, weekly: f64) -> Candidate {
    Candidate {
        key: key(name),
        reserve: false,
        signed_out: false,
        usage: Some(usage(five_hour, weekly)),
    }
}

/// A saved login whose usage isn't known.
pub(crate) fn unknown(name: &str) -> Candidate {
    Candidate {
        usage: None,
        ..login(name, 0.0, 0.0)
    }
}

pub(crate) fn reserve(candidate: Candidate) -> Candidate {
    Candidate {
        reserve: true,
        ..candidate
    }
}

pub(crate) fn signed_out(candidate: Candidate) -> Candidate {
    Candidate {
        signed_out: true,
        ..candidate
    }
}

/// The contract's shapes, as the daemon sends them.
pub(crate) mod api {
    use hotswap_protocol::accounts::{
        AccountEntry, AccountId, ActiveAccount, App, AppEntry, KnownUsage, Period, Service, Status, Usage, UsageSource,
        Window,
    };
    use hotswap_protocol::remote::RemoteAccount;
    use hotswap_protocol::time::Time;

    use super::{in_minutes, now};

    const DAY: i64 = 24 * 60;

    pub(crate) fn time(at: jiff::Timestamp) -> Time {
        at.into()
    }

    /// A reading with these windows, each `(period, percent used, minutes until it resets)`, and the
    /// status, peak, and back time the daemon gives it.
    pub(crate) fn known(windows: &[(Period, f64, Option<i64>)]) -> Usage {
        let windows: Vec<Window> = windows
            .iter()
            .map(|&(period, used_percent, resets_in)| Window {
                period,
                used_percent,
                resets_at: resets_in.map(|minutes| time(in_minutes(minutes))),
                out: used_percent >= 100.0,
            })
            .collect();
        let peak_percent = windows.iter().map(|window| window.used_percent).fold(0.0, f64::max);
        let out = windows.iter().any(|window| window.out);
        let status = if out {
            Status::Out
        } else if peak_percent >= 80.0 {
            Status::Low
        } else {
            Status::Ready
        };
        Usage::Known(KnownUsage {
            status,
            peak_percent,
            back_at: windows
                .iter()
                .filter(|window| window.out)
                .filter_map(|window| window.resets_at)
                .max(),
            windows,
            fable: None,
            plan: None,
            read_at: time(now()),
            source: UsageSource::Fresh,
            rate_limited_until: None,
            resets: None,
        })
    }

    /// Both windows, resetting in an hour and in three days.
    pub(crate) fn usage(five_hour: f64, weekly: f64) -> Usage {
        known(&[
            (Period::FiveHour, five_hour, Some(60)),
            (Period::Weekly, weekly, Some(3 * DAY)),
        ])
    }

    pub(crate) fn account(name: &str, usage: Usage) -> AccountEntry {
        AccountEntry {
            key: format!("key-{name}"),
            name: name.to_owned(),
            email: None,
            in_use: false,
            reserve: false,
            expires_at: None,
            signed_out: None,
            usage,
        }
    }

    pub(crate) fn entry(app: App, accounts: Vec<AccountEntry>) -> AppEntry {
        AppEntry {
            app,
            service: if app == App::Codex {
                Service::OpenAi
            } else {
                Service::Anthropic
            },
            setup_problem: None,
            auto_swap: None,
            active: ActiveAccount::Unsaved,
            last_switch: None,
            settling_until: None,
            chat_signed_out: false,
            accounts,
        }
    }

    /// The remote config's account, saved as `phone`.
    pub(crate) fn remote_account(reserve: bool) -> RemoteAccount {
        RemoteAccount {
            email: "phone@home.example".into(),
            saved: Some(AccountId {
                key: "u/o".into(),
                name: "phone".into(),
            }),
            reserve,
        }
    }
}
