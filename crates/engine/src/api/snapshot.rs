//! The accounts snapshot and its entries, built from the engine's state and what it last saw of each app,
//! so building them reads only memory. Every value that depends on time is worked out with core's rules as
//! of the snapshot's time, so neither the CLI nor a host applies a rule of its own.

use std::collections::{BTreeMap, BTreeSet};

use hotswap_core::model::{AccountKey, App, Service};
use hotswap_core::output::messages;
use hotswap_core::setup::{self, SetupProblem};
use hotswap_core::time::shift;
use hotswap_core::usage::cache::{Read, Reading, UsageCache};
use hotswap_core::usage::resets::{Banked, Usability};
use hotswap_core::usage::{Period, Status, Window, plan_name};
use hotswap_protocol::accounts as api;
use hotswap_protocol::time::Time;
use jiff::Timestamp;

use crate::accounts::listing::Seen;
use crate::accounts::usage::Reads;
use crate::engine::Engine;
use crate::ports::Ports;
use crate::state::SavedAccount;

impl<P: Ports> Engine<P> {
    /// The snapshot of the apps, in hotswap's order of apps, as the engine last looked at them, with the
    /// readings a refresh took. Setup problems are judged with the variables set where the client runs the
    /// apps.
    pub(super) fn snapshot(&self, apps: &BTreeSet<App>, reads: &Reads, set_variables: &[String]) -> api::Accounts {
        let now = self.now();
        api::Accounts {
            as_of: now.into(),
            apps: self.entries(apps, reads, set_variables, now).into_values().collect(),
        }
    }

    /// The apps' entries as of `now`, by app. An app the engine hasn't looked at yet has none.
    pub(super) fn entries(
        &self,
        apps: &BTreeSet<App>,
        reads: &Reads,
        set_variables: &[String],
        now: Timestamp,
    ) -> BTreeMap<App, api::AppEntry> {
        apps.iter()
            .filter_map(|&app| Some((app, self.app_entry(app, reads, set_variables, now)?)))
            .collect()
    }

    fn app_entry(&self, app: App, reads: &Reads, set_variables: &[String], now: Timestamp) -> Option<api::AppEntry> {
        let look = self.looks.get(&app)?;
        let accounts = self
            .state
            .logins(app)
            .map(|(saved, _)| {
                let key = &saved.account.key;
                let read = reads.get(&(app, key.clone())).cloned();
                entry_of(app, saved, look.active.key() == Some(key), read, now)
            })
            .collect();
        Some(api::AppEntry {
            app: app.into(),
            service: match app.service() {
                Service::Anthropic => api::Service::Anthropic,
                Service::OpenAi => api::Service::OpenAi,
            },
            setup_problem: setup::problem(&look.setup, set_variables)
                .as_ref()
                .map(setup_problem_value),
            auto_swap: app.auto_swaps().then(|| api::AutoSwap {
                on: self.settings.auto_swap(app),
                follows_default: self.settings.own_auto_swap(app).is_none(),
            }),
            active: match &look.active {
                Seen::None => api::ActiveAccount::None,
                Seen::Unsaved => api::ActiveAccount::Unsaved,
                Seen::Saved(key) => self
                    .account_id(app, key)
                    .map_or(api::ActiveAccount::Unsaved, api::ActiveAccount::Saved),
            },
            last_switch: self.state.app(app).last_switch.and_then(|switch| {
                Some(api::LastSwitch {
                    at: switch.at.into(),
                    to: self.account_id(app, &switch.to)?,
                })
            }),
            settling_until: self.settling_until(app, now).map(Into::into),
            chat_signed_out: look.chat_signed_out,
            threadless_rollouts: if app == App::Codex {
                u32::try_from(self.threadless_rollouts.len()).unwrap_or(u32::MAX)
            } else {
                0
            },
            accounts,
        })
    }

    /// Until when the app's running sessions may still use the login from before its last switch, while
    /// that is ahead. Only running Claude Code sessions pick up a switch, within the settle time.
    pub(super) fn settling_until(&self, app: App, now: Timestamp) -> Option<Timestamp> {
        self.state
            .app(app)
            .last_switch
            .filter(|_| app == App::ClaudeCode)
            .map(|switch| shift(switch.at, self.settings.settle()))
            .filter(|&until| now < until)
    }

    /// The entry of one saved login, as a result names it. It reads no usage, and counts as in use when the
    /// app was last seen using it.
    pub(super) fn account_entry(&self, app: App, key: &AccountKey) -> Option<api::AccountEntry> {
        let saved = self.state.account(app.service(), key)?;
        let in_use = self.state.app(app).last_active.as_ref() == Some(key);
        Some(entry_of(app, saved, in_use, None, self.now()))
    }

    /// An account by its key and its name now.
    pub(super) fn account_id(&self, app: App, key: &AccountKey) -> Option<api::AccountId> {
        Some(api::AccountId {
            key: key.to_string(),
            name: self.name(app, key)?.to_string(),
        })
    }
}

/// One saved login's entry, with its reading: `read` when one was taken for this request, else what
/// hotswap has without a call.
fn entry_of(app: App, saved: &SavedAccount, in_use: bool, read: Option<Read>, now: Timestamp) -> api::AccountEntry {
    let login = saved.logins.get(&app);
    let cache = login.map(|login| &login.usage);
    let read = read.unwrap_or_else(|| cache.map_or(Read::Unknown, |cache| cache.without_call(now)));
    api::AccountEntry {
        key: saved.account.key.to_string(),
        name: saved.account.name.to_string(),
        email: saved.account.email.clone(),
        in_use,
        expires_at: login.and_then(|login| login.meta.expires_at).map(Into::into),
        signed_out: login
            .and_then(|login| login.meta.signed_out.as_ref())
            .map(|mark| api::SignedOut {
                at: mark.at.into(),
                reason: mark.reason.into(),
                message: messages::signed_out_note(mark.reason).to_owned(),
            }),
        renewal_failed: login
            .and_then(|login| login.meta.renewal_failed.as_ref())
            .map(|failed| api::RenewalFailed {
                at: failed.at.into(),
                reason: failed.reason.clone(),
            }),
        usage: usage(read, cache, now),
    }
}

/// A reading as of `now`, with where it came from, or unknown without one; either way with the service's
/// rate limit.
fn usage(read: Read, cache: Option<&UsageCache>, now: Timestamp) -> api::Usage {
    let rate_limited_until = cache.and_then(|cache| cache.rate_limited_until(now)).map(Into::into);
    let (reading, source) = match read {
        Read::Fresh(reading) => (reading, api::UsageSource::Fresh),
        Read::Reused(reading) => (reading, api::UsageSource::Recent),
        Read::StandIn(reading) => (reading, api::UsageSource::StandIn),
        Read::Unknown | Read::Rejected => return api::Usage::Unknown { rate_limited_until },
    };
    api::Usage::Known(known_usage(&reading, source, rate_limited_until, now))
}

fn known_usage(
    reading: &Reading,
    source: api::UsageSource,
    rate_limited_until: Option<Time>,
    now: Timestamp,
) -> api::KnownUsage {
    let report = &reading.report;
    let usage = &report.usage;
    api::KnownUsage {
        status: match usage.status(now) {
            Status::Ready => api::Status::Ready,
            Status::Low => api::Status::Low,
            Status::Out => api::Status::Out,
        },
        peak_percent: usage.peak(now),
        back_at: usage.back_at(now).map(Into::into),
        windows: usage
            .windows()
            .map(|(period, window)| api::Window {
                period: match period {
                    Period::FiveHour => api::Period::FiveHour,
                    Period::Weekly => api::Period::Weekly,
                },
                used_percent: window.used_at(now),
                resets_at: reset_ahead(&window, now),
                out: window.is_out(now),
            })
            .collect(),
        fable: report.fable.map(|fable| api::FableUsage {
            used_percent: fable.window.used_at(now),
            resets_at: reset_ahead(&fable.window, now),
            out: fable.window.is_out(now),
            share_of_weekly_percent: fable.share_of_weekly,
        }),
        plan: report.plan.as_ref().map(|id| api::Plan {
            id: id.clone(),
            name: plan_name(id),
        }),
        read_at: reading.at.into(),
        source,
        rate_limited_until,
        resets: report
            .resets
            .as_ref()
            .map(|resets| api_resets(&resets.as_of(usage.weekly.and_then(|weekly| weekly.resets_at), now))),
        unlisted_resets: report.unlisted_resets.filter(|_| report.resets.is_none()),
    }
}

/// A window's reset time while it is ahead. A window whose reset time has passed starts again with the
/// account's next message.
fn reset_ahead(window: &Window, now: Timestamp) -> Option<Time> {
    window.resets_at.filter(|&at| now < at).map(Into::into)
}

/// The banked resets as of the snapshot's time.
pub(super) fn api_resets(banked: &Banked) -> api::Resets {
    api::Resets {
        count: banked.count,
        usable_count: banked.usable,
        kinds: banked
            .kinds
            .iter()
            .map(|kind| api::ResetGroup {
                kind: kind.kind.into(),
                count: kind.count,
                usable_count: kind.usable,
                reasons: kind.blockers.iter().map(|&blocker| blocker.into()).collect(),
                usable_at: kind.usable_at.map(Into::into),
            })
            .collect(),
        next_expires_at: banked.next_expiry.map(Into::into),
        items: banked
            .held
            .iter()
            .map(|reset| api::Reset {
                id: reset.id.clone(),
                kind: reset.kind.into(),
                label: reset.label.clone(),
                clears: reset.clears.clone(),
                count: reset.count,
                expires_at: reset.expires_at.map(Into::into),
                usable: match reset.usability {
                    Usability::Now => Some(true),
                    Usability::Blocked(_) => Some(false),
                    Usability::Unknown => None,
                },
                reason: reset.usability.blocker().map(api::UnusableReason::from),
            })
            .collect(),
    }
}

/// A setup problem as a code, and the words `list` shows.
pub(super) fn setup_problem_value(problem: &SetupProblem) -> api::SetupProblem {
    api::SetupProblem {
        code: match problem {
            SetupProblem::Environment(_) => api::SetupProblemCode::Environment,
            SetupProblem::NotInstalled { .. } => api::SetupProblemCode::NotInstalled,
            SetupProblem::NotAvailable => api::SetupProblemCode::NotAvailable,
            SetupProblem::Keyring => api::SetupProblemCode::Keyring,
            SetupProblem::Unreadable(_) => api::SetupProblemCode::Unreadable,
        },
        message: problem.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use hotswap_core::usage::cache::Reading;
    use hotswap_core::usage::resets::{Grant, Resets};
    use hotswap_core::usage::{FableAllowance, Usage, UsageRead, UsageReport};
    use jiff::SignedDuration;

    use super::*;

    fn now() -> Timestamp {
        "2026-11-12T15:00:00Z".parse().unwrap()
    }

    fn reading(five_hour: f64, resets_in_minutes: i64) -> Reading {
        Reading {
            report: UsageReport {
                usage: Usage {
                    five_hour: Some(Window {
                        used_percent: five_hour,
                        resets_at: Some(now() + SignedDuration::from_mins(resets_in_minutes)),
                    }),
                    weekly: Some(Window {
                        used_percent: 20.0,
                        resets_at: None,
                    }),
                },
                ..UsageReport::default()
            },
            at: now() - SignedDuration::from_secs(5),
        }
    }

    #[test]
    fn a_plan_carries_the_services_id_and_its_short_name_for_people() {
        let planned = |id: &str| {
            let mut planned = reading(10.0, 60);
            planned.report.plan = Some(id.into());
            known(usage(Read::Fresh(planned), None, now())).plan
        };
        assert_eq!(
            planned("self_serve_business_prolite"),
            Some(api::Plan {
                id: "self_serve_business_prolite".into(),
                name: Some("Business".into()),
            })
        );
        assert_eq!(planned("enterprise_some_new_tier").map(|plan| plan.name), Some(None));
        assert_eq!(known(usage(Read::Fresh(reading(10.0, 60)), None, now())).plan, None);
    }

    #[test]
    fn fables_allowance_is_shown_as_of_the_snapshot_apart_from_the_status_and_peak() {
        let fable = |used_percent, resets_in: i64| FableAllowance {
            window: Window {
                used_percent,
                resets_at: Some(now() + SignedDuration::from_mins(resets_in)),
            },
            share_of_weekly: Some(50.0),
        };
        let mut full = reading(10.0, 60);
        full.report.fable = Some(fable(100.0, 30));
        let shown = known(usage(Read::Fresh(full), None, now()));
        assert_eq!(shown.status, api::Status::Ready);
        assert_eq!(shown.peak_percent, 20.0);
        assert_eq!(
            shown.fable,
            Some(api::FableUsage {
                used_percent: 100.0,
                resets_at: Some((now() + SignedDuration::from_mins(30)).into()),
                out: true,
                share_of_weekly_percent: Some(50.0),
            })
        );

        let mut reset = reading(10.0, 60);
        reset.report.fable = Some(fable(100.0, -1));
        let fable = known(usage(Read::StandIn(reset), None, now())).fable.unwrap();
        assert_eq!((fable.used_percent, fable.resets_at, fable.out), (0.0, None, false));
    }

    #[test]
    fn a_reading_standing_in_during_a_rate_limit_says_until_when() {
        let mut cache = UsageCache::default();
        let report = UsageReport {
            usage: reading(10.0, 60).report.usage,
            ..UsageReport::default()
        };
        cache.record(UsageRead::Limits(report), now() - SignedDuration::from_mins(1));
        let until = now() + SignedDuration::from_mins(5);
        let read = cache.record(UsageRead::RateLimitedUntil(until), now());
        let usage = known(usage(read, Some(&cache), now()));
        assert_eq!(usage.source, api::UsageSource::StandIn);
        assert_eq!(usage.rate_limited_until, Some(until.into()));
    }

    #[test]
    fn banked_resets_are_counted_as_of_the_snapshot_with_each_one_listed() {
        let grant = |id: &str, ends_in: i64, usable_now, reason: Option<&str>| Grant {
            id: id.to_owned(),
            service_type: Some("full".into()),
            clears: vec!["five_hour".into()],
            count: 1,
            ends_at: Some(now() + SignedDuration::from_mins(ends_in)),
            usable_now,
            unavailable_reason: reason.map(str::to_owned),
            ..Grant::default()
        };
        let mut with_resets = reading(10.0, 60);
        with_resets.report.resets = Some(Resets {
            grants: vec![
                grant("ended", -1, Some(true), None),
                grant("g1", 90, Some(true), None),
                grant("g2", 30, Some(false), Some("cooldown")),
            ],
            usable_count: None,
        });
        let resets = known(usage(Read::Fresh(with_resets), None, now())).resets.unwrap();
        assert_eq!(
            resets,
            api::Resets {
                count: 2,
                usable_count: 1,
                kinds: vec![api::ResetGroup {
                    kind: api::ResetKind::Full,
                    count: 2,
                    usable_count: 1,
                    reasons: vec![api::UnusableReason::Cooldown],
                    usable_at: None,
                }],
                next_expires_at: Some((now() + SignedDuration::from_mins(30)).into()),
                items: vec![
                    api::Reset {
                        id: "g1".into(),
                        kind: api::ResetKind::Full,
                        label: None,
                        clears: vec!["five_hour".into()],
                        count: 1,
                        expires_at: Some((now() + SignedDuration::from_mins(90)).into()),
                        usable: Some(true),
                        reason: None,
                    },
                    api::Reset {
                        id: "g2".into(),
                        kind: api::ResetKind::Full,
                        label: None,
                        clears: vec!["five_hour".into()],
                        count: 1,
                        expires_at: Some((now() + SignedDuration::from_mins(30)).into()),
                        usable: Some(false),
                        reason: Some(api::UnusableReason::Cooldown),
                    },
                ],
            }
        );
        assert_eq!(known(usage(Read::Fresh(reading(10.0, 60)), None, now())).resets, None);
    }

    fn known(usage: api::Usage) -> api::KnownUsage {
        match usage {
            api::Usage::Known(known) => known,
            other => panic!("expected a reading, got {other:?}"),
        }
    }

    #[test]
    fn a_readings_provenance_follows_how_the_cache_gave_it() {
        for (read, source) in [
            (Read::Fresh(reading(10.0, 60)), api::UsageSource::Fresh),
            (Read::Reused(reading(10.0, 60)), api::UsageSource::Recent),
            (Read::StandIn(reading(10.0, 60)), api::UsageSource::StandIn),
        ] {
            let usage = known(usage(read, None, now()));
            assert_eq!(usage.source, source);
            assert_eq!(Timestamp::from(usage.read_at), now() - SignedDuration::from_secs(5));
        }
    }

    #[test]
    fn an_out_account_says_when_it_is_back() {
        let usage = known(usage(Read::Fresh(reading(100.0, 30)), None, now()));
        assert_eq!(usage.status, api::Status::Out);
        assert_eq!(usage.peak_percent, 100.0);
        assert_eq!(
            usage.back_at.map(Timestamp::from),
            Some(now() + SignedDuration::from_mins(30))
        );
        assert!(usage.windows[0].out);
        assert_eq!(usage.windows[1].period, api::Period::Weekly);
    }

    #[test]
    fn a_window_whose_reset_time_passed_shows_0_percent_and_no_reset_time() {
        let usage = known(usage(Read::StandIn(reading(100.0, -1)), None, now()));
        assert_eq!(usage.status, api::Status::Ready);
        assert_eq!(usage.windows[0].used_percent, 0.0);
        assert_eq!(usage.windows[0].resets_at, None);
        assert!(!usage.windows[0].out);
        assert_eq!(usage.back_at, None);
    }

    #[test]
    fn without_a_reading_the_usage_is_unknown_with_any_rate_limit_still_ahead() {
        let mut cache = UsageCache::default();
        let until = now() + SignedDuration::from_mins(5);
        cache.record(UsageRead::RateLimitedUntil(until), now());
        assert_eq!(
            usage(Read::Unknown, Some(&cache), now()),
            api::Usage::Unknown {
                rate_limited_until: Some(until.into())
            }
        );
        assert_eq!(
            usage(Read::Rejected, None, now()),
            api::Usage::Unknown {
                rate_limited_until: None
            }
        );
    }

    #[test]
    fn a_setup_problem_has_a_code_and_the_words_list_shows() {
        assert_eq!(
            setup_problem_value(&SetupProblem::Environment(vec!["ANTHROPIC_API_KEY".into()])),
            api::SetupProblem {
                code: api::SetupProblemCode::Environment,
                message: String::from(
                    "ANTHROPIC_API_KEY is set, so Claude Code ignores your saved accounts; unset it to let hotswap switch Claude Code"
                ),
            }
        );
    }
}
