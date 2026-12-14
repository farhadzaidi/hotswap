//! Usage windows, readings, and an account's status.

pub mod cache;
pub mod resets;

use std::fmt;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use self::resets::Resets;

/// Peak usage at or above this percentage makes an account low.
pub(crate) const LOW_PERCENT: f64 = 80.0;

/// Usage at or above this percentage puts a window at its limit.
const FULL_PERCENT: f64 = 100.0;

/// Which usage-limit period a window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    FiveHour,
    Weekly,
}

/// One usage-limit period: how much is used, and when it resets.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub used_percent: f64,
    pub resets_at: Option<Timestamp>,
}

impl Window {
    /// The percentage used as of `now`. A window whose reset time has passed is usable again.
    pub fn used_at(&self, now: Timestamp) -> f64 {
        if self.resets_at.is_some_and(|at| at <= now) {
            0.0
        } else {
            self.used_percent
        }
    }

    /// At its limit: full, with a reset time in the future or unknown.
    pub fn is_out(&self, now: Timestamp) -> bool {
        self.used_at(now) >= FULL_PERCENT
    }
}

/// An account's usage. The plan decides which windows exist.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub five_hour: Option<Window>,
    pub weekly: Option<Window>,
}

impl Usage {
    /// The windows that exist, 5-hour first.
    pub fn windows(&self) -> impl Iterator<Item = (Period, Window)> {
        [(Period::FiveHour, self.five_hour), (Period::Weekly, self.weekly)]
            .into_iter()
            .filter_map(|(period, window)| window.map(|window| (period, window)))
    }

    /// The higher percentage used of the two windows, as of `now`.
    pub fn peak(&self, now: Timestamp) -> f64 {
        self.windows().map(|(_, w)| w.used_at(now)).fold(0.0, f64::max)
    }

    /// Whether any window is at its limit.
    pub fn is_out(&self, now: Timestamp) -> bool {
        self.windows().any(|(_, w)| w.is_out(now))
    }

    pub fn status(&self, now: Timestamp) -> Status {
        if self.is_out(now) {
            Status::Out
        } else if self.peak(now) >= LOW_PERCENT {
            Status::Low
        } else {
            Status::Ready
        }
    }

    /// When every window at its limit has reset. `None` when the account isn't out, or when a full window's
    /// reset time is unknown.
    pub fn back_at(&self, now: Timestamp) -> Option<Timestamp> {
        let mut back = None;
        for (_, window) in self.windows().filter(|(_, w)| w.is_out(now)) {
            let resets_at = window.resets_at?;
            back = back.max(Some(resets_at));
        }
        back
    }
}

/// Usage in short form, such as `5h 18%, 7d 40%`, with only the windows that exist.
impl fmt::Display for Usage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, (period, window)) in self.windows().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            let label = match period {
                Period::FiveHour => "5h",
                Period::Weekly => "7d",
            };
            write!(f, "{label} {}", whole_percent(window.used_percent))?;
        }
        Ok(())
    }
}

/// A percentage as shown to people: whole, rounded down, such as `51%`.
pub(crate) fn whole_percent(percent: f64) -> String {
    format!("{:.0}%", percent.max(0.0).floor())
}

/// Fable's weekly allowance of its own, which some Anthropic accounts have. It stands apart from the
/// windows: it never changes an account's status, its peak, or which account is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FableAllowance {
    /// How much of Fable's own allowance is used, and when it resets.
    pub window: Window,
    /// How much of the whole weekly limit the allowance is, in percent, when the service says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_of_weekly: Option<f64>,
}

/// What a service reported in one usage read: the windows, Fable's allowance when the account has one, the
/// plan when the service names it, and the banked resets, which are `None` when the inventory was missing or
/// malformed. A cached reading saves it, leaving out what the service didn't give.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageReport {
    pub usage: Usage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fable: Option<FableAllowance>,
    /// The plan's id as the service gives it, such as Codex's `pro`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets: Option<Resets>,
    /// How many resets the account holds when the service gave that count but its list couldn't be read,
    /// which leaves `resets` unknown: Codex's credit count without its credit list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlisted_resets: Option<u32>,
}

/// Codex's long plan ids, by the short name of their plan family.
const PLAN_FAMILIES: &[(&str, &str)] = &[
    ("self_serve_business_prolite", "Business"),
    ("self_serve_business_usage_based", "Business"),
    ("enterprise_cbp_automation", "Enterprise"),
    ("enterprise_cbp_trial", "Enterprise"),
    ("enterprise_cbp_usage_based", "Enterprise"),
    ("free_workspace", "Free"),
];

/// A plan's short name for people, from the id a service gives it: a long id of a known family by its family,
/// `self_serve_business_prolite` reading `Business`, and an id of one word as that word, `pro` reading `Pro`.
/// Any other id has no short name, so a person never sees the service's id, and it doesn't widen a column.
pub fn plan_name(id: &str) -> Option<String> {
    if let Some(&(_, family)) = PLAN_FAMILIES.iter().find(|&&(long, _)| long == id) {
        return Some(family.to_owned());
    }
    let word = id.to_ascii_lowercase();
    if word.is_empty() || !word.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(match word.as_str() {
        "prolite" => String::from("Pro Lite"),
        "k12" => String::from("K-12"),
        _ => {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
                .unwrap_or_default()
        }
    })
}

/// How a usage read ended.
#[derive(Debug, Clone, PartialEq)]
pub enum UsageRead {
    Limits(UsageReport),
    /// The service asked hotswap not to ask again until then.
    RateLimitedUntil(Timestamp),
    /// The service refused the login, which means it is signed out.
    Rejected,
    Unknown,
}

/// An account's usage status. The order is from most room to least.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Ready,
    Low,
    Out,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{in_minutes, now, usage, window};

    #[test]
    fn an_account_with_a_full_window_is_out() {
        assert_eq!(usage(100.0, 20.0).status(now()), Status::Out);
        assert_eq!(usage(20.0, 104.0).status(now()), Status::Out);
    }

    #[test]
    fn a_full_window_with_an_unknown_reset_time_is_out() {
        let usage = Usage {
            five_hour: Some(Window {
                used_percent: 100.0,
                resets_at: None,
            }),
            weekly: None,
        };
        assert_eq!(usage.status(now()), Status::Out);
    }

    #[test]
    fn a_full_window_whose_reset_time_passed_is_usable_again() {
        let usage = Usage {
            five_hour: Some(window(100.0, -1)),
            weekly: Some(window(10.0, 600)),
        };
        assert_eq!(usage.status(now()), Status::Ready);
        assert!(usage.peak(now()) < 11.0);
    }

    #[test]
    fn an_account_at_eighty_percent_on_either_window_is_low() {
        assert_eq!(usage(80.0, 10.0).status(now()), Status::Low);
        assert_eq!(usage(10.0, 99.9).status(now()), Status::Low);
    }

    #[test]
    fn an_account_below_eighty_percent_is_ready() {
        assert_eq!(usage(79.9, 0.0).status(now()), Status::Ready);
    }

    #[test]
    fn usage_with_no_windows_is_ready() {
        assert_eq!(Usage::default().status(now()), Status::Ready);
    }

    #[test]
    fn peak_is_the_higher_window() {
        assert!((usage(30.0, 70.0).peak(now()) - 70.0).abs() < f64::EPSILON);
    }

    #[test]
    fn an_account_is_back_when_its_last_full_window_resets() {
        let usage = Usage {
            five_hour: Some(window(100.0, 30)),
            weekly: Some(window(100.0, 90)),
        };
        assert_eq!(usage.back_at(now()), Some(in_minutes(90)));
    }

    #[test]
    fn a_window_with_room_does_not_delay_coming_back() {
        let usage = Usage {
            five_hour: Some(window(100.0, 30)),
            weekly: Some(window(50.0, 900)),
        };
        assert_eq!(usage.back_at(now()), Some(in_minutes(30)));
    }

    #[test]
    fn an_account_that_is_not_out_has_no_back_time() {
        assert_eq!(usage(50.0, 50.0).back_at(now()), None);
    }

    #[test]
    fn a_full_window_with_no_reset_time_has_no_back_time() {
        let usage = Usage {
            five_hour: Some(window(100.0, 30)),
            weekly: Some(Window {
                used_percent: 100.0,
                resets_at: None,
            }),
        };
        assert_eq!(usage.back_at(now()), None);
    }

    #[test]
    fn short_form_lists_known_windows_in_whole_percents() {
        assert_eq!(usage(18.4, 40.9).to_string(), "5h 18%, 7d 40%");
        let weekly_only = Usage {
            five_hour: None,
            weekly: Some(window(3.0, 60)),
        };
        assert_eq!(weekly_only.to_string(), "7d 3%");
    }

    #[test]
    fn a_plan_has_a_short_name_for_people_or_none_never_the_services_id() {
        for (id, name) in [
            ("pro", Some("Pro")),
            ("plus", Some("Plus")),
            ("prolite", Some("Pro Lite")),
            ("k12", Some("K-12")),
            ("self_serve_business_prolite", Some("Business")),
            ("self_serve_business_usage_based", Some("Business")),
            ("enterprise_cbp_usage_based", Some("Enterprise")),
            ("free_workspace", Some("Free")),
            ("enterprise_some_new_tier", None),
            ("", None),
        ] {
            assert_eq!(plan_name(id).as_deref(), name, "{id}");
        }
    }

    #[test]
    fn statuses_order_from_most_room_to_least() {
        assert!(Status::Ready < Status::Low && Status::Low < Status::Out);
    }
}
