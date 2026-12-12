//! Banked resets in words: the resets line under an account in the list, and one row per kind, as
//! `reset list` and a refused `reset` show them.

use hotswap_protocol::accounts::{ResetGroup, ResetKind, Resets, UnusableReason};
use jiff::tz::TimeZone;

use super::Context;
use crate::output::messages::{self, blocker_text};
use crate::output::style::{Cell, Color, Style};
use crate::time::format_date;
use crate::usage::resets::{Blocker, FIVE_HOUR_WINDOW, Kind, OVERAGE_WINDOW};

impl Context<'_> {
    /// An account's banked resets by kind, such as `↻ 1 full · 3 Fable (cooldown) · next expires Dec 10`.
    /// A kind with no reset usable now is fainter still.
    pub(super) fn resets_line(&self, resets: &Resets) -> Cell {
        let mut line = self.cell().paint("↻ ", Color::Dim);
        let mut parts: Vec<(String, Color)> = resets
            .kinds
            .iter()
            .map(|group| {
                let tone = if group.usable_count > 0 {
                    Color::Dim
                } else {
                    Color::Faint
                };
                (group_text(group), tone)
            })
            .collect();
        if let Some(at) = resets.next_expires_at {
            let when = if resets.count == 1 { "expires" } else { "next expires" };
            parts.push((format!("{when} {}", format_date(at.into(), self.tz)), Color::Dim));
        }
        for (i, (text, tone)) in parts.iter().enumerate() {
            if i > 0 {
                line = line.paint(" · ", Color::Dim);
            }
            line = line.paint(text, *tone);
        }
        line
    }
}

/// One row per kind of an account's resets: the kind, how many, what they clear, when the first ends, and
/// whether they can be used now, such as `Fable  ×3  clears 5h and Fable weekly  expires Dec 10  cooldown`.
pub(crate) fn kind_rows(resets: &Resets, style: Style, tz: &TimeZone) -> Vec<Vec<Cell>> {
    resets
        .kinds
        .iter()
        .map(|group| {
            let items = || resets.items.iter().filter(|item| item.kind == group.kind);
            let mut clears: Vec<&str> = Vec::new();
            for name in items().flat_map(|item| clears_names(&item.clears, item.kind)) {
                if !clears.contains(&name) {
                    clears.push(name);
                }
            }
            // A reset that names no window, such as a Codex credit, clears every window the account has.
            let clears = if clears.is_empty() {
                String::from("clears every window")
            } else {
                format!("clears {}", and_list(&clears))
            };
            let expires = items()
                .filter_map(|item| item.expires_at)
                .min()
                .map(|at| format!("expires {}", format_date(at.into(), tz)))
                .unwrap_or_default();
            let usable = usable_text(group);
            let usable = if group.usable_count >= group.count {
                style.cell().plain(&usable)
            } else {
                style.cell().paint(&usable, Color::Yellow)
            };
            vec![
                style.cell().plain(kind_word(group.kind)),
                style.cell().plain(&format!("×{}", group.count)),
                style.cell().plain(&clears),
                style.cell().plain(&expires),
                usable,
            ]
        })
        .collect()
}

/// Whether a kind's resets can be used now: `usable now`, why not, or both counts when only some can.
fn usable_text(group: &ResetGroup) -> String {
    match (group.usable_count, group.count) {
        (usable, count) if usable >= count => String::from("usable now"),
        (0, _) => reasons_text(group),
        (usable, count) => format!("{usable} usable now, {} {}", count - usable, reasons_text(group)),
    }
}

/// One kind of reset: `3 Fable` when all can be used now, `3 Fable (cooldown)` when none can, and
/// `1 Fable (+2 blocked weekly)` when some can.
fn group_text(group: &ResetGroup) -> String {
    let kind = kind_word(group.kind);
    match (group.usable_count, group.count) {
        (usable, count) if usable >= count => format!("{count} {kind}"),
        (0, count) => format!("{count} {kind} ({})", reasons_text(group)),
        (usable, count) => format!("{usable} {kind} (+{} {})", count - usable, reasons_text(group)),
    }
}

/// Why a kind's other resets can't be used now, or `not usable now` when the service doesn't say.
fn reasons_text(group: &ResetGroup) -> String {
    if group.reasons.is_empty() {
        return String::from(blocker_text(Blocker::Other));
    }
    group
        .reasons
        .iter()
        .map(|&reason| reason_text(reason))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A kind of reset as the list and messages name it.
pub(crate) fn kind_word(kind: ResetKind) -> &'static str {
    known_kind(kind).map_or("other", messages::kind_word)
}

/// The kind the API names, when this build knows it. A newer daemon may name kinds it doesn't.
fn known_kind(kind: ResetKind) -> Option<Kind> {
    match kind {
        ResetKind::Full => Some(Kind::Full),
        ResetKind::FiveHour => Some(Kind::FiveHour),
        ResetKind::Weekly => Some(Kind::Weekly),
        ResetKind::Fable => Some(Kind::Fable),
        ResetKind::Other => None,
    }
}

fn reason_text(reason: UnusableReason) -> &'static str {
    blocker_text(match reason {
        UnusableReason::Cooldown => Blocker::Cooldown,
        UnusableReason::BlockedWeekly => Blocker::BlockedWeekly,
        UnusableReason::NeedsLimit => Blocker::NeedsLimit,
        UnusableReason::NotApplicable => Blocker::NotApplicable,
        UnusableReason::NotUsableNow | UnusableReason::Other => Blocker::Other,
    })
}

/// The windows a reset clears, by the names hotswap gives them, each once. The extra weekly usage a reset
/// clears is Fable's for a Fable reset, and the weekly window's otherwise, as Claude Code says it.
pub(crate) fn clears_names(clears: &[String], kind: ResetKind) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    for window in clears {
        let name = match window.as_str() {
            FIVE_HOUR_WINDOW => "5h",
            "seven_day_opus" => "Opus weekly",
            "seven_day_sonnet" => "Sonnet weekly",
            OVERAGE_WINDOW if kind == ResetKind::Fable => "Fable weekly",
            "seven_day" | OVERAGE_WINDOW => "weekly",
            other => other,
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Words joined as a sentence lists them: `5h`, `5h and weekly`, or `5h, weekly and Fable weekly`.
pub(crate) fn and_list(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use hotswap_protocol::accounts::Reset;

    use super::*;
    use crate::output::checklist::columns;

    fn owned(windows: &[&str]) -> Vec<String> {
        windows.iter().map(|&window| window.to_owned()).collect()
    }

    #[test]
    fn what_a_reset_clears_is_named_once_each_and_extra_weekly_usage_by_its_kind() {
        let full = owned(&["five_hour", "seven_day", "seven_day_sonnet"]);
        assert_eq!(clears_names(&full, ResetKind::Full), ["5h", "weekly", "Sonnet weekly"]);
        let fable = owned(&["seven_day_overage_included"]);
        assert_eq!(clears_names(&fable, ResetKind::Fable), ["Fable weekly"]);
        let weekly = owned(&["seven_day", "seven_day_overage_included", "novel"]);
        assert_eq!(clears_names(&weekly, ResetKind::Weekly), ["weekly", "novel"]);
    }

    #[test]
    fn words_are_joined_as_a_sentence_lists_them() {
        assert_eq!(and_list(&[]), "");
        assert_eq!(and_list(&["5h"]), "5h");
        assert_eq!(and_list(&["5h", "weekly"]), "5h and weekly");
        assert_eq!(
            and_list(&["5h", "weekly", "Fable weekly"]),
            "5h, weekly and Fable weekly"
        );
    }

    fn item(id: &str, kind: ResetKind, clears: &[&str], expires: Option<&str>) -> Reset {
        Reset {
            id: id.into(),
            kind,
            label: None,
            clears: owned(clears),
            count: 1,
            expires_at: expires.map(|at| at.parse::<jiff::Timestamp>().unwrap().into()),
            usable: None,
            reason: None,
        }
    }

    fn group(kind: ResetKind, count: u32, usable_count: u32, reasons: &[UnusableReason]) -> ResetGroup {
        ResetGroup {
            kind,
            count,
            usable_count,
            reasons: reasons.to_vec(),
        }
    }

    #[test]
    fn each_kind_is_a_row_with_its_count_what_it_clears_its_first_end_and_whether_it_can_be_used() {
        let resets = Resets {
            count: 6,
            usable_count: 2,
            kinds: vec![
                group(ResetKind::Full, 3, 1, &[UnusableReason::Cooldown]),
                group(ResetKind::Fable, 2, 0, &[UnusableReason::BlockedWeekly]),
                group(ResetKind::Weekly, 1, 1, &[]),
            ],
            next_expires_at: None,
            items: vec![
                item(
                    "f1",
                    ResetKind::Full,
                    &["five_hour", "seven_day"],
                    Some("2026-12-12T09:00:00Z"),
                ),
                item("f2", ResetKind::Full, &[], Some("2026-12-02T09:00:00Z")),
                item(
                    "g1",
                    ResetKind::Fable,
                    &["five_hour", "seven_day_overage_included"],
                    None,
                ),
                item("c1", ResetKind::Weekly, &[], None),
            ],
        };
        assert_eq!(
            columns(&kind_rows(&resets, Style::Plain, &TimeZone::UTC)),
            [
                "full     ×3   clears 5h and weekly         expires Dec 2   1 usable now, 2 cooldown",
                "Fable    ×2   clears 5h and Fable weekly                   blocked weekly",
                "weekly   ×1   clears every window                          usable now",
            ]
        );
    }

    #[test]
    fn a_kind_the_service_gives_no_reason_for_is_not_usable_now() {
        let resets = Resets {
            count: 2,
            usable_count: 0,
            kinds: vec![group(ResetKind::Full, 2, 0, &[])],
            next_expires_at: None,
            items: vec![],
        };
        let rows = columns(&kind_rows(&resets, Style::Plain, &TimeZone::UTC));
        assert!(rows[0].ends_with("not usable now"), "{rows:?}");
    }
}
