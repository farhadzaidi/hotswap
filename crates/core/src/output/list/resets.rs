//! Banked resets in words: the resets line under an account in the list, and the table that `reset list` and a
//! refused `reset` show, under a legend of what each kind clears.

use hotswap_protocol::accounts::{ResetGroup, ResetKind, Resets, UnusableReason};
use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::Context;
use crate::output::checklist::{COLUMN_GAP, columns};
use crate::output::messages::{self, usable_text};
use crate::output::style::{Cell, Color, Style, visible_width};
use crate::time::format_date;
use crate::usage::resets::{Blocker, FIVE_HOUR_WINDOW, Kind, OVERAGE_WINDOW};

/// The order of the kinds in a legend: the kinds people spend most first.
const LEGEND_ORDER: [ResetKind; 5] = [
    ResetKind::Full,
    ResetKind::Fable,
    ResetKind::FiveHour,
    ResetKind::Weekly,
    ResetKind::Other,
];

/// The parts of a legend or a note, joined on one line.
const PART_GAP: &str = " · ";

impl Context<'_> {
    /// An account's banked resets by kind, such as `↻ 1 full · 3 Fable (usable in a few minutes) · next
    /// expires Dec 10`. A kind with no reset usable now is fainter still.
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
                (group_text(group, self.now, self.tz), tone)
            })
            .collect();
        if let Some(at) = resets.next_expires_at {
            let when = if resets.count == 1 { "expires" } else { "next expires" };
            parts.push((format!("{when} {}", format_date(at.into(), self.tz)), Color::Dim));
        }
        for (i, (text, tone)) in parts.iter().enumerate() {
            if i > 0 {
                line = line.paint(PART_GAP, Color::Dim);
            }
            line = line.paint(text, *tone);
        }
        line
    }
}

impl Context<'_> {
    /// How many resets an account holds when only their count could be read, such as `↻ 2 resets`.
    pub(super) fn unlisted_line(&self, count: u32) -> Cell {
        let resets = if count == 1 { "reset" } else { "resets" };
        self.cell().paint(&format!("↻ {count} {resets}"), Color::Dim)
    }
}

/// One account's resets in a reset table, after `lead`: its name and plan, or nothing when the table shows
/// one account's resets alone.
pub(crate) struct Holder<'a> {
    pub(crate) lead: Option<Cell>,
    pub(crate) resets: Held<'a>,
}

/// What a holder's resets are known as.
#[derive(Clone, Copy)]
pub(crate) enum Held<'a> {
    Listed(&'a Resets),
    /// Only how many: the service's list of them couldn't be read.
    Counted(u32),
}

/// The word for resets whose kinds aren't known.
const UNLISTED_KIND: &str = "banked";

/// One line of a reset table, before it is laid out.
struct KindLine {
    kind: &'static str,
    count: u32,
    expires: String,
    status: String,
}

impl Held<'_> {
    /// One line per kind; resets known only by their count make one `banked` line.
    fn lines(&self, now: Timestamp, tz: &TimeZone) -> Vec<KindLine> {
        match *self {
            Held::Listed(resets) => resets
                .kinds
                .iter()
                .map(|group| KindLine {
                    kind: kind_word(group.kind),
                    count: group.count,
                    expires: first_end(resets, group.kind, tz),
                    status: status_text(group, now, tz),
                })
                .collect(),
            Held::Counted(count) => vec![KindLine {
                kind: UNLISTED_KIND,
                count,
                expires: String::new(),
                status: String::from("details unavailable"),
            }],
        }
    }

    fn listed(&self) -> Option<&Resets> {
        match *self {
            Held::Listed(resets) => Some(resets),
            Held::Counted(_) => None,
        }
    }
}

/// Accounts' resets as `reset list` shows them: `legend`, the parts that say what each kind clears, and
/// `lines`, one per kind each account holds.
pub(crate) struct ResetTable {
    pub(crate) legend: Vec<String>,
    pub(crate) lines: Vec<String>,
}

impl ResetTable {
    /// The table's lines, one per kind, in columns: the lead, the kind and how many, the first end, and in
    /// yellow, only when some can't be used now, when they become usable. A status that would take a line
    /// past `width` columns goes on the next line, under the kind.
    pub(crate) fn of(holders: &[Holder<'_>], width: usize, style: Style, now: Timestamp, tz: &TimeZone) -> Self {
        let lines: Vec<Vec<KindLine>> = holders.iter().map(|holder| holder.resets.lines(now, tz)).collect();
        let kind_width = lines.iter().flatten().map(|line| line.kind.len()).max().unwrap_or(0);
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        let mut lead_width = 0;
        for (holder, kinds) in holders.iter().zip(&lines) {
            for (i, line) in kinds.iter().enumerate() {
                let lead = match (&holder.lead, i) {
                    (Some(lead), 0) => lead.clone(),
                    _ => style.cell(),
                };
                lead_width = lead_width.max(lead.width);
                let kind = format!("{:<kind_width$} ×{}", line.kind, line.count);
                rows.push(vec![
                    lead,
                    style.cell().plain(&kind),
                    style.cell().plain(&line.expires),
                    style.cell().paint(&line.status, Color::Yellow),
                ]);
            }
        }
        // A status too wide for its line moves to the next line, which starts where the kind column does.
        let mut moved = Vec::new();
        let measured = columns(&rows);
        for (row, line) in rows.iter_mut().zip(measured) {
            let status = if visible_width(&line) > width {
                row.last_mut().map(|status| std::mem::replace(status, style.cell()))
            } else {
                None
            };
            moved.push(status);
        }
        let under_kind = if lead_width > 0 {
            lead_width + COLUMN_GAP.len()
        } else {
            0
        };
        let mut lines = Vec::new();
        for (line, status) in columns(&rows).into_iter().zip(moved) {
            lines.push(line);
            lines.extend(status.map(|status| format!("{}{}", " ".repeat(under_kind), status.text)));
        }
        Self {
            legend: legend(holders),
            lines,
        }
    }
}

/// What each kind the holders hold clears, such as `full clears 5h + weekly`, in the legend's order. A kind
/// none of whose resets names a window, such as a Codex credit, clears every window.
fn legend(holders: &[Holder<'_>]) -> Vec<String> {
    let listed: Vec<&Resets> = holders.iter().filter_map(|holder| holder.resets.listed()).collect();
    LEGEND_ORDER
        .iter()
        .filter(|&&kind| {
            listed
                .iter()
                .any(|resets| resets.kinds.iter().any(|group| group.kind == kind))
        })
        .map(|&kind| {
            let mut clears: Vec<&str> = Vec::new();
            let items = listed.iter().flat_map(|resets| &resets.items);
            for name in items
                .filter(|item| item.kind == kind)
                .flat_map(|item| clears_names(&item.clears, item.kind))
            {
                if !clears.contains(&name) {
                    clears.push(name);
                }
            }
            let clears = if clears.is_empty() {
                String::from("every window")
            } else {
                clears.join(" + ")
            };
            format!("{} clears {clears}", kind_word(kind))
        })
        .collect()
}

/// `expires <date>` for the kind's first end, or nothing when none of its resets ends.
fn first_end(resets: &Resets, kind: ResetKind, tz: &TimeZone) -> String {
    resets
        .items
        .iter()
        .filter(|item| item.kind == kind)
        .filter_map(|item| item.expires_at)
        .min()
        .map(|at| format!("expires {}", format_date(at.into(), tz)))
        .unwrap_or_default()
}

/// Parts joined by ` · ` on as few lines as keep each within `room` columns. A part wider than `room` gets a
/// line of its own.
pub(crate) fn wrap_parts<'a>(parts: impl IntoIterator<Item = &'a str>, room: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for part in parts {
        match lines.last_mut() {
            Some(line) if line.chars().count() + PART_GAP.chars().count() + part.chars().count() <= room => {
                line.push_str(PART_GAP);
                line.push_str(part);
            }
            _ => lines.push(part.to_owned()),
        }
    }
    lines
}

/// A kind's status in a reset table: nothing when all can be used now, else when the others become usable,
/// with how many when only some can.
fn status_text(group: &ResetGroup, now: Timestamp, tz: &TimeZone) -> String {
    match (group.usable_count, group.count) {
        (usable, count) if usable >= count => String::new(),
        (0, _) => reasons_text(group, now, tz),
        (usable, count) => format!("{} {}", count - usable, reasons_text(group, now, tz)),
    }
}

/// One kind of reset: `3 Fable` when all can be used now, `3 Fable (usable in a few minutes)` when none can,
/// and `1 Fable (+2 usable Sat 2 PM)` when some can.
fn group_text(group: &ResetGroup, now: Timestamp, tz: &TimeZone) -> String {
    let kind = kind_word(group.kind);
    match (group.usable_count, group.count) {
        (usable, count) if usable >= count => format!("{count} {kind}"),
        (0, count) => format!("{count} {kind} ({})", reasons_text(group, now, tz)),
        (usable, count) => format!("{usable} {kind} (+{} {})", count - usable, reasons_text(group, now, tz)),
    }
}

/// When a kind's other resets become usable, or `not usable now` when the service doesn't say why not.
fn reasons_text(group: &ResetGroup, now: Timestamp, tz: &TimeZone) -> String {
    let usable_at = group.usable_at.map(Timestamp::from);
    if group.reasons.is_empty() {
        return usable_text(Blocker::Other, usable_at, now, tz);
    }
    group
        .reasons
        .iter()
        .map(|&reason| usable_text(blocker(reason), usable_at, now, tz))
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

fn blocker(reason: UnusableReason) -> Blocker {
    match reason {
        UnusableReason::Cooldown => Blocker::Cooldown,
        UnusableReason::BlockedWeekly => Blocker::BlockedWeekly,
        UnusableReason::NeedsLimit => Blocker::NeedsLimit,
        UnusableReason::NotApplicable => Blocker::NotApplicable,
        UnusableReason::NotUsableNow | UnusableReason::Other => Blocker::Other,
    }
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
    use jiff::SignedDuration;

    use super::*;
    use crate::testing::now;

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

    #[test]
    fn parts_wrap_at_their_gaps_to_fit_the_room() {
        assert_eq!(wrap_parts(["ab", "cd", "ef"], 7), ["ab · cd", "ef"]);
        assert_eq!(wrap_parts(["ab", "cd"], 20), ["ab · cd"]);
        assert_eq!(wrap_parts(["a-long-part", "b"], 4), ["a-long-part", "b"]);
    }

    fn item(kind: ResetKind, clears: &[&str], expires: Option<&str>) -> Reset {
        Reset {
            id: String::from("r"),
            kind,
            label: None,
            clears: owned(clears),
            count: 1,
            expires_at: expires.map(|at| at.parse::<Timestamp>().unwrap().into()),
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
            usable_at: None,
        }
    }

    fn mixed() -> Resets {
        Resets {
            count: 6,
            usable_count: 2,
            kinds: vec![
                group(ResetKind::Full, 3, 1, &[UnusableReason::Cooldown]),
                group(ResetKind::Weekly, 1, 1, &[]),
                ResetGroup {
                    usable_at: Some((now() + SignedDuration::from_hours(26)).into()),
                    ..group(ResetKind::Fable, 2, 0, &[UnusableReason::BlockedWeekly])
                },
            ],
            next_expires_at: None,
            items: vec![
                item(
                    ResetKind::Full,
                    &["five_hour", "seven_day"],
                    Some("2026-12-12T09:00:00Z"),
                ),
                item(ResetKind::Full, &[], Some("2026-12-02T09:00:00Z")),
                item(ResetKind::Fable, &["five_hour", "seven_day_overage_included"], None),
                item(ResetKind::Weekly, &[], None),
            ],
        }
    }

    fn table(resets: &Resets, lead: Option<&str>, width: usize) -> ResetTable {
        let holder = Holder {
            lead: lead.map(|lead| Style::Plain.cell().plain(lead)),
            resets: Held::Listed(resets),
        };
        ResetTable::of(&[holder], width, Style::Plain, now(), &TimeZone::UTC)
    }

    #[test]
    fn each_kind_is_a_line_with_its_count_its_first_end_and_only_what_cant_be_used_now() {
        let resets = mixed();
        let table = table(&resets, None, 100);
        assert_eq!(
            table.lines,
            [
                "full   ×3   expires Dec 2   2 usable in a few minutes",
                "weekly ×1",
                "Fable  ×2                   usable Sun 2 PM",
            ]
        );
        assert_eq!(
            table.legend,
            [
                "full clears 5h + weekly",
                "Fable clears 5h + Fable weekly",
                "weekly clears every window",
            ]
        );
    }

    #[test]
    fn a_status_that_would_pass_the_width_goes_on_the_next_line_under_the_kind() {
        let resets = mixed();
        let table = table(&resets, Some("a-long-name"), 60);
        assert_eq!(
            table.lines,
            [
                "a-long-name   full   ×3   expires Dec 2",
                "              2 usable in a few minutes",
                "              weekly ×1",
                "              Fable  ×2                   usable Sun 2 PM",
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
        assert_eq!(table(&resets, None, 100).lines, ["full ×2   not usable now"]);
    }

    #[test]
    fn a_weekly_hold_without_a_reset_time_is_usable_after_the_weekly_reset() {
        let resets = Resets {
            count: 1,
            usable_count: 0,
            kinds: vec![group(ResetKind::Fable, 1, 0, &[UnusableReason::BlockedWeekly])],
            next_expires_at: None,
            items: vec![],
        };
        assert_eq!(
            table(&resets, None, 100).lines,
            ["Fable ×1   usable after the weekly reset"]
        );
    }
}
