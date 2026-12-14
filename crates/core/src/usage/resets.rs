//! Banked resets: what an account holds as of a moment, by kind, whether each can be used now, and which
//! one a spend takes.
//!
//! A service lists grants, each holding some resets, and the facts it gives about them. Everything that
//! depends on time is decided here, as of the moment asked, so a reading's resets stay right as it ages.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::model::App;
use crate::refusal::Refusal;

/// The service's name for the 5-hour window, among the windows a reset clears.
pub(crate) const FIVE_HOUR_WINDOW: &str = "five_hour";
/// The service's name for the extra weekly usage a reset clears.
pub(crate) const OVERAGE_WINDOW: &str = "seven_day_overage_included";

/// The banked resets a service listed for an account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resets {
    pub grants: Vec<Grant>,
    /// How many of the account's resets can be used now, when the service says so only for the account as a
    /// whole, as Codex does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usable_count: Option<u32>,
}

/// One grant of resets, as the service listed it. A Codex credit is a grant of one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Grant {
    pub id: String,
    /// The service's own type for it, such as `session` or `codex_rate_limits`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_type: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub gives_back_weekly: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The service's names for the windows it clears, such as `five_hour`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clears: Vec<String>,
    pub count: u32,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<Timestamp>,
    /// `None` when the service doesn't say for each reset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usable_now: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_requires_limit: Option<bool>,
}

/// What a reset clears, as Claude Code names it. The order is the order the list shows kinds in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Full,
    FiveHour,
    Weekly,
    Fable,
}

/// Why a reset can't be used now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Blocker {
    /// Another reset was spent moments ago.
    Cooldown,
    /// The weekly window is full.
    BlockedWeekly,
    /// It is held until the account reaches a limit.
    NeedsLimit,
    /// The service counts fewer resets as applying now than the account holds, without saying which or
    /// why, as Codex does. It informs only: a spend is still sent, and the service's answer decides.
    NotApplicable,
    /// Any other reason, or none given.
    Other,
}

/// Whether a reset can be used now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usability {
    Now,
    Blocked(Blocker),
    /// The service doesn't say for each reset.
    Unknown,
}

impl Usability {
    pub fn blocker(self) -> Option<Blocker> {
        match self {
            Usability::Blocked(blocker) => Some(blocker),
            Usability::Now | Usability::Unknown => None,
        }
    }
}

/// The resets an account holds as of a moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Banked {
    pub count: u32,
    /// How many can be used now.
    pub usable: u32,
    /// Each kind held, in [`Kind`]'s order.
    pub kinds: Vec<KindCount>,
    /// The earliest end of any reset held.
    pub next_expiry: Option<Timestamp>,
    /// Each grant that counts, in the service's order.
    pub held: Vec<Held>,
}

/// The resets of one kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindCount {
    pub kind: Kind,
    pub count: u32,
    pub usable: u32,
    /// Why the others can't be used now, each once, in [`Blocker`]'s order.
    pub blockers: Vec<Blocker>,
    /// When the resets the weekly window holds become usable: its reset time, when that is known and ahead.
    pub usable_at: Option<Timestamp>,
}

/// One grant that counts now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub id: String,
    pub kind: Kind,
    pub label: Option<String>,
    pub clears: Vec<String>,
    pub count: u32,
    pub expires_at: Option<Timestamp>,
    pub usability: Usability,
}

/// What a service answered a request to spend a reset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpendAnswer {
    /// The reset was spent. Anthropic names the windows it cleared; Codex says how many it reset.
    Spent {
        cleared: Vec<String>,
        windows_reset: Option<u32>,
    },
    /// The service spent nothing: its answer, such as `cooldown` or `nothing_to_reset`, and any reason.
    Refused { answer: String, reason: Option<String> },
}

/// Which reset a spend takes: one of a kind, or the one with an id. There is no "any": a reset of a kind
/// that wasn't asked for is never spent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Which {
    Kind(Kind),
    Id(String),
}

/// Why no reset can be spent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unspendable {
    NoResets,
    /// No reset has the id, or is of the kind, asked for.
    NoSuchReset,
    /// The reset asked for, or every reset of the kind, can't be used now, for these reasons.
    NotUsable(Vec<Blocker>),
}

impl Resets {
    /// The resets held as of `now`. A grant that is paused, holds none, hasn't started, or has ended counts
    /// for nothing. `weekly_resets_at` is the reading's weekly reset, which frees the resets the weekly window
    /// holds.
    pub fn as_of(&self, weekly_resets_at: Option<Timestamp>, now: Timestamp) -> Banked {
        let held: Vec<Held> = self
            .grants
            .iter()
            .filter(|grant| {
                !grant.paused
                    && grant.count > 0
                    && grant.starts_at.is_none_or(|at| at <= now)
                    && grant.ends_at.is_none_or(|at| now < at)
            })
            .map(Grant::held)
            .collect();
        let mut kinds: Vec<KindCount> = Vec::new();
        for reset in &held {
            let at = match kinds.binary_search_by_key(&reset.kind, |kind| kind.kind) {
                Ok(at) => at,
                Err(at) => {
                    kinds.insert(
                        at,
                        KindCount {
                            kind: reset.kind,
                            count: 0,
                            usable: 0,
                            blockers: Vec::new(),
                            usable_at: None,
                        },
                    );
                    at
                }
            };
            let kind = &mut kinds[at];
            kind.count = kind.count.saturating_add(reset.count);
            match reset.usability {
                Usability::Now | Usability::Unknown => kind.usable = kind.usable.saturating_add(reset.count),
                Usability::Blocked(blocker) => add_blocker(&mut kind.blockers, blocker),
            }
        }
        for kind in &mut kinds {
            if kind.blockers.contains(&Blocker::BlockedWeekly) {
                kind.usable_at = weekly_resets_at.filter(|&at| now < at);
            }
        }
        // A service that counts usable resets only for the whole account can still say that fewer apply than
        // held, which places them when every reset is of one kind.
        if let ([kind], Some(usable)) = (kinds.as_mut_slice(), self.usable_count)
            && held.iter().all(|reset| reset.usability == Usability::Unknown)
            && usable < kind.count
        {
            kind.usable = usable;
            add_blocker(&mut kind.blockers, Blocker::NotApplicable);
        }
        Banked {
            count: kinds.iter().map(|kind| kind.count).fold(0, u32::saturating_add),
            usable: kinds.iter().map(|kind| kind.usable).fold(0, u32::saturating_add),
            next_expiry: held.iter().filter_map(|reset| reset.expires_at).min(),
            kinds,
            held,
        }
    }

    /// The moments at which what these resets say changes by time alone, past ones too: a grant starts or
    /// ends.
    pub fn changes(&self) -> impl Iterator<Item = Timestamp> + '_ {
        self.grants
            .iter()
            .flat_map(|grant| [grant.starts_at, grant.ends_at])
            .flatten()
    }
}

impl Grant {
    fn held(&self) -> Held {
        Held {
            id: self.id.clone(),
            kind: self.kind(),
            label: self.label.clone(),
            clears: self.clears.clone(),
            count: self.count,
            expires_at: self.ends_at,
            usability: self.usability(),
        }
    }

    /// The kind as Claude Code decides it: one that gives back weekly usage is a Fable reset, else its type
    /// names it, else what it clears.
    fn kind(&self) -> Kind {
        if self.gives_back_weekly {
            return Kind::Fable;
        }
        match self.service_type.as_deref() {
            Some("session") => Kind::FiveHour,
            Some("weekly") => Kind::Weekly,
            Some("fable") => Kind::Fable,
            Some("full" | "codex_rate_limits") => Kind::Full,
            _ => {
                let five_hour = self.clears.iter().any(|window| window == FIVE_HOUR_WINDOW);
                let other = self.clears.iter().any(|window| window != FIVE_HOUR_WINDOW);
                match (five_hour, other) {
                    (true, false) => Kind::FiveHour,
                    (false, true) => Kind::Weekly,
                    _ => Kind::Full,
                }
            }
        }
    }

    /// Whether it can be used now. Without a reason, a reset that isn't usable is held until a limit,
    /// unless the service says it needs none.
    fn usability(&self) -> Usability {
        match self.usable_now {
            None => Usability::Unknown,
            Some(true) => Usability::Now,
            Some(false) => Usability::Blocked(match self.unavailable_reason.as_deref() {
                Some("cooldown") => Blocker::Cooldown,
                Some("blocked_seven_day") => Blocker::BlockedWeekly,
                Some("needs_limit") => Blocker::NeedsLimit,
                Some(_) => Blocker::Other,
                None if self.use_requires_limit == Some(false) => Blocker::Other,
                None => Blocker::NeedsLimit,
            }),
        }
    }
}

impl Banked {
    /// The reset a spend takes: the one with the id, or, of the kind, the usable one that expires first, with
    /// one that never expires last. A reset the service says nothing about for itself counts as usable: an
    /// account's own count of those that apply only informs, and the service's answer to the spend decides.
    ///
    /// # Errors
    ///
    /// Returns why none can be spent: the account holds none, none has the id or is of the kind, or it can't
    /// be used now.
    pub fn pick(&self, which: &Which) -> Result<&Held, Unspendable> {
        if self.count == 0 {
            return Err(Unspendable::NoResets);
        }
        let kind = match which {
            Which::Id(id) => {
                let reset = self
                    .held
                    .iter()
                    .find(|reset| &reset.id == id)
                    .ok_or(Unspendable::NoSuchReset)?;
                return match reset.usability {
                    Usability::Blocked(blocker) => Err(Unspendable::NotUsable(vec![blocker])),
                    Usability::Now | Usability::Unknown => Ok(reset),
                };
            }
            Which::Kind(kind) => *kind,
        };
        if !self.kinds.iter().any(|counted| counted.kind == kind) {
            return Err(Unspendable::NoSuchReset);
        }
        self.held
            .iter()
            .filter(|reset| reset.kind == kind && reset.usability.blocker().is_none())
            .min_by_key(|reset| reset.expires_at.unwrap_or(Timestamp::MAX))
            .ok_or_else(|| Unspendable::NotUsable(self.blockers(kind)))
    }

    /// Why the resets of a kind can't be used now.
    fn blockers(&self, kind: Kind) -> Vec<Blocker> {
        self.kinds
            .iter()
            .find(|counted| counted.kind == kind)
            .map(|counted| counted.blockers.clone())
            .unwrap_or_default()
    }
}

/// Adds a reason once, keeping [`Blocker`]'s order.
fn add_blocker(blockers: &mut Vec<Blocker>, blocker: Blocker) {
    if let Err(at) = blockers.binary_search(&blocker) {
        blockers.insert(at, blocker);
    }
}

/// For a request that names no app, the app that spends resets and has the account saved, from the apps it is
/// saved for. `account` is how the request named it.
///
/// # Errors
///
/// Refuses when both apps that spend resets have the account, when only the desktop app has it, or when no
/// app has it.
pub fn reset_app(saved_for: &[App], account: &str) -> Result<App, Refusal> {
    let spenders: Vec<App> = saved_for.iter().copied().filter(|&app| app.spends_resets()).collect();
    match (spenders.as_slice(), saved_for) {
        ([app], _) => Ok(*app),
        ([_, _, ..], _) => Err(Refusal::AmbiguousAccount {
            account: account.to_owned(),
        }),
        ([], [_, ..]) => Err(Refusal::DesktopResets),
        ([], []) => Err(Refusal::NoMatchingAccount {
            account: account.to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{blocked, ending_in, grant, in_minutes, now};

    fn resets(grants: Vec<Grant>) -> Resets {
        Resets {
            grants,
            usable_count: None,
        }
    }

    /// A Codex credit: one full reset, whose usability the service gives only for the account.
    fn credit(id: &str) -> Grant {
        Grant {
            usable_now: None,
            ..grant(id, "codex_rate_limits", 1)
        }
    }

    fn kinds(banked: &Banked) -> Vec<(Kind, u32, u32, Vec<Blocker>)> {
        banked
            .kinds
            .iter()
            .map(|kind| (kind.kind, kind.count, kind.usable, kind.blockers.clone()))
            .collect()
    }

    #[test]
    fn a_grant_that_gives_back_weekly_usage_is_a_fable_reset_whatever_its_type() {
        let fable = Grant {
            gives_back_weekly: true,
            ..grant("g", "full", 1)
        };
        assert_eq!(resets(vec![fable]).as_of(None, now()).held[0].kind, Kind::Fable);
    }

    #[test]
    fn a_label_never_decides_a_resets_kind() {
        let labelled = |label: &str, service_type: Option<&str>, clears: &[&str]| Grant {
            label: Some(label.to_owned()),
            service_type: service_type.map(str::to_owned),
            clears: clears.iter().map(|&window| window.to_owned()).collect(),
            ..grant("g", "x", 1)
        };
        for (grant, kind) in [
            (labelled("Fable reset", Some("full"), &[]), Kind::Full),
            (labelled("Fable reset", None, &["five_hour"]), Kind::FiveHour),
            (labelled("Fable reset", None, &["seven_day"]), Kind::Weekly),
            (labelled("Full reset", Some("weekly"), &[]), Kind::Weekly),
        ] {
            assert_eq!(
                resets(vec![grant.clone()]).as_of(None, now()).held[0].kind,
                kind,
                "{grant:?}"
            );
        }
    }

    #[test]
    fn a_grants_type_names_its_kind_and_codex_credits_are_full() {
        for (service_type, kind) in [
            ("session", Kind::FiveHour),
            ("weekly", Kind::Weekly),
            ("full", Kind::Full),
            ("codex_rate_limits", Kind::Full),
        ] {
            assert_eq!(
                resets(vec![grant("g", service_type, 1)]).as_of(None, now()).held[0].kind,
                kind,
                "{service_type}"
            );
        }
    }

    #[test]
    fn without_a_known_type_what_a_grant_clears_decides_its_kind() {
        let clearing = |clears: &[&str]| Grant {
            service_type: Some("novel".into()),
            clears: clears.iter().map(|&window| window.to_owned()).collect(),
            ..grant("g", "x", 1)
        };
        for (clears, kind) in [
            (&["five_hour"][..], Kind::FiveHour),
            (&["seven_day", "seven_day_opus"][..], Kind::Weekly),
            (&["five_hour", "seven_day"][..], Kind::Full),
            (&[][..], Kind::Full),
        ] {
            assert_eq!(
                resets(vec![clearing(clears)]).as_of(None, now()).held[0].kind,
                kind,
                "{clears:?}"
            );
        }
    }

    #[test]
    fn paused_empty_unstarted_and_ended_grants_count_for_nothing() {
        let banked = resets(vec![
            Grant {
                paused: true,
                ..grant("paused", "full", 1)
            },
            grant("empty", "full", 0),
            Grant {
                starts_at: Some(in_minutes(1)),
                ..grant("later", "full", 1)
            },
            ending_in(grant("ended", "full", 1), 0),
            Grant {
                starts_at: Some(in_minutes(-1)),
                ..ending_in(grant("current", "full", 2), 1)
            },
        ])
        .as_of(None, now());
        assert_eq!(banked.count, 2);
        assert_eq!(banked.held.len(), 1);
        assert_eq!(banked.held[0].id, "current");
    }

    #[test]
    fn kinds_are_counted_in_order_with_their_usable_resets_and_why_the_others_wait() {
        let banked = resets(vec![
            blocked(grant("fable-1", "full", 1), "cooldown"),
            Grant {
                gives_back_weekly: true,
                ..blocked(grant("fable-2", "full", 2), "blocked_seven_day")
            },
            Grant {
                gives_back_weekly: true,
                ..grant("fable-3", "full", 1)
            },
            grant("full", "full", 1),
        ])
        .as_of(None, now());
        assert_eq!(
            kinds(&banked),
            [
                (Kind::Full, 2, 1, vec![Blocker::Cooldown]),
                (Kind::Fable, 3, 1, vec![Blocker::BlockedWeekly]),
            ]
        );
        assert_eq!((banked.count, banked.usable), (5, 2));
    }

    #[test]
    fn resets_the_weekly_window_holds_are_usable_at_its_reset_while_that_is_ahead() {
        let held = || {
            resets(vec![
                blocked(grant("full", "full", 1), "cooldown"),
                Grant {
                    gives_back_weekly: true,
                    ..blocked(grant("fable", "full", 1), "blocked_seven_day")
                },
            ])
        };
        let usable_at = |weekly: Option<Timestamp>| -> Vec<Option<Timestamp>> {
            held()
                .as_of(weekly, now())
                .kinds
                .iter()
                .map(|kind| kind.usable_at)
                .collect()
        };
        assert_eq!(usable_at(Some(in_minutes(90))), [None, Some(in_minutes(90))]);
        assert_eq!(usable_at(Some(in_minutes(-1))), [None, None]);
        assert_eq!(usable_at(None), [None, None]);
    }

    #[test]
    fn a_reset_without_a_reason_waits_for_a_limit_unless_it_needs_none() {
        let waiting = Grant {
            usable_now: Some(false),
            ..grant("g", "full", 1)
        };
        let free = Grant {
            use_requires_limit: Some(false),
            ..waiting.clone()
        };
        assert_eq!(
            resets(vec![waiting]).as_of(None, now()).held[0].usability,
            Usability::Blocked(Blocker::NeedsLimit)
        );
        assert_eq!(
            resets(vec![free]).as_of(None, now()).held[0].usability,
            Usability::Blocked(Blocker::Other)
        );
        assert_eq!(
            resets(vec![blocked(grant("g", "full", 1), "plan_paused")])
                .as_of(None, now())
                .held[0]
                .usability,
            Usability::Blocked(Blocker::Other)
        );
    }

    #[test]
    fn an_accounts_own_usable_count_places_codex_credits() {
        let codex = |usable_count| Resets {
            grants: vec![credit("c1"), credit("c2")],
            usable_count: Some(usable_count),
        };
        assert_eq!(kinds(&codex(2).as_of(None, now())), [(Kind::Full, 2, 2, vec![])]);
        assert_eq!(
            kinds(&codex(1).as_of(None, now())),
            [(Kind::Full, 2, 1, vec![Blocker::NotApplicable])]
        );
        assert_eq!(
            kinds(&codex(0).as_of(None, now())),
            [(Kind::Full, 2, 0, vec![Blocker::NotApplicable])]
        );
    }

    #[test]
    fn the_next_expiry_is_the_earliest_end_of_any_reset_held() {
        let banked = resets(vec![
            grant("never", "full", 1),
            ending_in(grant("late", "full", 1), 90),
            ending_in(grant("soon", "full", 1), 30),
        ])
        .as_of(None, now());
        assert_eq!(banked.next_expiry, Some(in_minutes(30)));
    }

    const FULL: &Which = &Which::Kind(Kind::Full);

    fn id(id: &str) -> Which {
        Which::Id(id.to_owned())
    }

    fn fable(id: &str) -> Grant {
        Grant {
            gives_back_weekly: true,
            ..grant(id, "full", 1)
        }
    }

    #[test]
    fn of_a_kind_the_usable_reset_that_expires_first_is_spent() {
        let banked = resets(vec![
            grant("never", "full", 1),
            ending_in(blocked(grant("blocked", "full", 1), "cooldown"), 10),
            ending_in(grant("late", "full", 1), 90),
            ending_in(grant("soon", "full", 1), 30),
        ])
        .as_of(None, now());
        assert_eq!(banked.pick(FULL).map(|reset| reset.id.as_str()), Ok("soon"));
        let without_ends = resets(vec![grant("never", "full", 1)]).as_of(None, now());
        assert_eq!(without_ends.pick(FULL).map(|reset| reset.id.as_str()), Ok("never"));
    }

    #[test]
    fn a_full_spend_never_takes_a_fable_reset_however_soon_it_expires() {
        let banked = resets(vec![
            ending_in(fable("fable"), 5),
            ending_in(grant("full", "full", 1), 90),
        ])
        .as_of(None, now());
        assert_eq!(banked.pick(FULL).map(|reset| reset.id.as_str()), Ok("full"));
        assert_eq!(
            banked.pick(&Which::Kind(Kind::Fable)).map(|reset| reset.id.as_str()),
            Ok("fable")
        );
        let only_fable = resets(vec![fable("fable")]).as_of(None, now());
        assert_eq!(only_fable.pick(FULL), Err(Unspendable::NoSuchReset));
        assert_eq!(
            only_fable.pick(&id("fable")).map(|reset| reset.id.as_str()),
            Ok("fable")
        );
    }

    #[test]
    fn a_reset_named_by_its_id_is_spent_when_it_can_be_used() {
        let banked = resets(vec![grant("a", "full", 1), ending_in(grant("b", "full", 1), 5)]).as_of(None, now());
        assert_eq!(banked.pick(&id("a")).map(|reset| reset.id.as_str()), Ok("a"));
        assert_eq!(banked.pick(&id("c")), Err(Unspendable::NoSuchReset));
    }

    #[test]
    fn nothing_is_spent_without_resets_or_with_none_of_the_kind_usable() {
        assert_eq!(resets(vec![]).as_of(None, now()).pick(FULL), Err(Unspendable::NoResets));
        let waiting = resets(vec![
            blocked(grant("a", "full", 1), "cooldown"),
            blocked(grant("b", "weekly", 1), "blocked_seven_day"),
        ])
        .as_of(None, now());
        assert_eq!(waiting.pick(FULL), Err(Unspendable::NotUsable(vec![Blocker::Cooldown])));
        assert_eq!(
            waiting.pick(&id("b")),
            Err(Unspendable::NotUsable(vec![Blocker::BlockedWeekly]))
        );
    }

    #[test]
    fn codex_credits_are_spent_whatever_the_account_says_applies() {
        let codex = |usable_count| {
            Resets {
                grants: vec![credit("c1"), ending_in(credit("c2"), 60)],
                usable_count: Some(usable_count),
            }
            .as_of(None, now())
        };
        assert_eq!(codex(1).pick(FULL).map(|reset| reset.id.as_str()), Ok("c2"));
        assert_eq!(codex(0).pick(FULL).map(|reset| reset.id.as_str()), Ok("c2"));
        assert_eq!(codex(0).pick(&id("c1")).map(|reset| reset.id.as_str()), Ok("c1"));
    }

    #[test]
    fn a_grant_starting_or_ending_changes_what_the_resets_say() {
        let starting = Grant {
            starts_at: Some(in_minutes(5)),
            ..ending_in(grant("g", "full", 1), 60)
        };
        assert_eq!(
            resets(vec![starting]).changes().collect::<Vec<_>>(),
            [in_minutes(5), in_minutes(60)]
        );
    }

    #[test]
    fn a_reset_goes_to_the_one_app_that_spends_resets_and_has_the_account() {
        assert_eq!(
            reset_app(&[App::ClaudeCode, App::ClaudeDesktop], "work"),
            Ok(App::ClaudeCode)
        );
        assert_eq!(reset_app(&[App::Codex], "work"), Ok(App::Codex));
    }

    #[test]
    fn an_account_saved_for_both_apps_that_spend_resets_needs_the_app_named() {
        assert_eq!(
            reset_app(&[App::ClaudeCode, App::Codex], "work"),
            Err(Refusal::AmbiguousAccount {
                account: String::from("work")
            })
        );
    }

    #[test]
    fn an_account_saved_only_for_the_desktop_app_has_no_resets_to_spend() {
        assert_eq!(reset_app(&[App::ClaudeDesktop], "work"), Err(Refusal::DesktopResets));
    }

    #[test]
    fn an_account_saved_for_no_app_matches_nothing() {
        assert_eq!(
            reset_app(&[], "work"),
            Err(Refusal::NoMatchingAccount {
                account: String::from("work")
            })
        );
    }
}
