//! The snapshot as sections and rows: the Claude apps share a section, with one row per account, in the
//! list's order.

use std::cmp::Ordering;

use hotswap_protocol::accounts::{
    AccountEntry, Accounts, AppEntry, KnownUsage, SetupProblemCode, SignedOutReason, Status, Usage,
};
use hotswap_protocol::time::Time;
use jiff::Timestamp;

use super::FABLE_LABEL;
use super::bars::period_labels;
use crate::model::App;

/// The snapshot's sections, each with its rows in the list's order.
pub(super) fn sorted_sections(accounts: &Accounts) -> Vec<(Section<'_>, Vec<Row<'_>>)> {
    let now = Timestamp::from(accounts.as_of);
    sections(accounts)
        .into_iter()
        .map(|section| {
            let mut rows = section.rows(now);
            rows.sort_by(row_order);
            (section, rows)
        })
        .collect()
}

/// Whether an app's saved login of the account expired as of `now`: its renewal was refused, or its expiry
/// has passed.
pub(super) fn login_expired(account: &AccountEntry, now: Timestamp) -> bool {
    account
        .signed_out
        .as_ref()
        .is_some_and(|mark| mark.reason == SignedOutReason::Expired)
        || account.expires_at.is_some_and(|at| Timestamp::from(at) <= now)
}

/// The snapshot's apps, one section per service, skipping apps this build doesn't know.
fn sections(accounts: &Accounts) -> Vec<Section<'_>> {
    let mut sections: Vec<Section<'_>> = Vec::new();
    for entry in &accounts.apps {
        let Ok(app) = App::try_from(entry.app) else {
            continue;
        };
        match sections
            .iter_mut()
            .find(|section| section.service() == Some(app.service()))
        {
            Some(section) => section.entries.push((app, entry)),
            None => sections.push(Section {
                kind: SectionKind::Codex,
                entries: vec![(app, entry)],
            }),
        }
    }
    for section in &mut sections {
        let all: Vec<App> = section.entries.iter().map(|(app, _)| *app).collect();
        let here: Vec<App> = section
            .entries
            .iter()
            .filter(|(_, entry)| available(entry))
            .map(|(app, _)| *app)
            .collect();
        // An app this OS can't have still heads its section when the command names it alone.
        section.kind = SectionKind::of(if here.is_empty() { all } else { here }.into_iter());
    }
    sections
}

/// Whether this OS can have the app at all. One it can't stays out of its section's heading and tags, and
/// shows only its absence line.
fn available(entry: &AppEntry) -> bool {
    entry
        .setup_problem
        .as_ref()
        .is_none_or(|problem| problem.code != SetupProblemCode::NotAvailable)
}

/// One section: the Claude apps together or alone, or Codex.
pub(super) struct Section<'a> {
    pub(super) kind: SectionKind,
    pub(super) entries: Vec<(App, &'a AppEntry)>,
}

impl<'a> Section<'a> {
    fn service(&self) -> Option<crate::model::Service> {
        self.entries.first().map(|(app, _)| app.service())
    }

    /// One row per account, in the order the apps first saved them. An account saved on both Claude apps
    /// shows the first app's login, and the other's reading beside it, unless that app's login expired, which
    /// the status column says instead.
    fn rows(&self, now: Timestamp) -> Vec<Row<'a>> {
        let mut rows: Vec<Row<'a>> = Vec::new();
        for &(app, entry) in &self.entries {
            for account in &entry.accounts {
                let at = rows
                    .iter()
                    .position(|row| row.account.key == account.key)
                    .unwrap_or_else(|| {
                        rows.push(Row {
                            account,
                            saved_on: Vec::new(),
                            in_use: Vec::new(),
                            expired_on: Vec::new(),
                            other: None,
                        });
                        rows.len() - 1
                    });
                let row = &mut rows[at];
                let expired = login_expired(account, now);
                if !row.saved_on.is_empty()
                    && row.other.is_none()
                    && !expired
                    && let Usage::Known(usage) = &account.usage
                {
                    row.other = Some((app, usage));
                }
                row.saved_on.push(app);
                if account.in_use {
                    row.in_use.push(app);
                }
                if expired {
                    row.expired_on.push(app);
                }
            }
        }
        rows
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SectionKind {
    /// Both Claude apps, which share accounts.
    Claude,
    ClaudeCode,
    ClaudeDesktop,
    Codex,
}

impl SectionKind {
    fn of(apps: impl Iterator<Item = App>) -> Self {
        let apps: Vec<App> = apps.collect();
        match apps.as_slice() {
            [App::ClaudeCode] => SectionKind::ClaudeCode,
            [App::ClaudeDesktop] => SectionKind::ClaudeDesktop,
            [App::Codex] => SectionKind::Codex,
            _ => SectionKind::Claude,
        }
    }

    pub(super) fn heading(self) -> &'static str {
        match self {
            SectionKind::Claude => "CLAUDE   ● code  ○ desktop",
            SectionKind::ClaudeCode => "CLAUDE CODE",
            SectionKind::ClaudeDesktop => "CLAUDE DESKTOP",
            SectionKind::Codex => "CODEX",
        }
    }

    /// The section's title without the apps' marks, as `reset list` heads it.
    pub(super) fn title(self) -> &'static str {
        match self {
            SectionKind::Claude => "CLAUDE",
            SectionKind::ClaudeCode | SectionKind::ClaudeDesktop | SectionKind::Codex => self.heading(),
        }
    }
}

/// One account in a section.
pub(super) struct Row<'a> {
    /// The account's entry in the first app it is saved on.
    pub(super) account: &'a AccountEntry,
    /// The section's apps the account has a saved login on.
    pub(super) saved_on: Vec<App>,
    /// The section's apps that use the account now, in the section's order.
    pub(super) in_use: Vec<App>,
    /// The section's apps whose saved login of the account expired, in the section's order.
    pub(super) expired_on: Vec<App>,
    /// Another Claude app's reading for the same account.
    pub(super) other: Option<(App, &'a KnownUsage)>,
}

/// What a row shows for its usage. A signed-out mark wins over any reading.
#[derive(Clone, Copy)]
pub(super) enum Reading<'a> {
    Usage(&'a KnownUsage, Status),
    /// No reading, with until when the service asked hotswap not to call.
    Unknown(Option<Time>),
    SignedOut(&'a str),
}

impl<'a> Row<'a> {
    pub(super) fn reading(&self) -> Reading<'a> {
        let account = self.account;
        match (&account.signed_out, &account.usage) {
            (Some(mark), _) => Reading::SignedOut(&mark.message),
            (None, Usage::Known(usage)) if usage.status != Status::Other => Reading::Usage(usage, usage.status),
            (None, Usage::Unknown { rate_limited_until }) => Reading::Unknown(*rate_limited_until),
            (None, _) => Reading::Unknown(None),
        }
    }

    /// The width of the longest label among the bars the row draws.
    pub(super) fn label_width(&self) -> usize {
        let Reading::Usage(usage, _) = self.reading() else {
            return 0;
        };
        let windows = usage
            .windows
            .iter()
            .filter_map(|window| period_labels(window.period).map(|(label, _)| label));
        windows
            .chain(usage.fable.as_ref().map(|_| FABLE_LABEL))
            .map(str::len)
            .max()
            .unwrap_or(0)
    }
}

/// Where an account's row goes in the list, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RowGroup {
    InUse,
    Ready,
    Low,
    Out,
    Unknown,
}

impl RowGroup {
    fn of(row: &Row<'_>) -> Self {
        if !row.in_use.is_empty() {
            return Self::InUse;
        }
        match row.reading() {
            Reading::Usage(_, Status::Ready) => Self::Ready,
            Reading::Usage(_, Status::Low) => Self::Low,
            Reading::Usage(_, Status::Out) => Self::Out,
            _ => Self::Unknown,
        }
    }
}

/// Accounts in use, then ready and low ones with the most room first, then out ones back soonest first,
/// then accounts with unknown usage.
fn row_order(a: &Row<'_>, b: &Row<'_>) -> Ordering {
    let (group_a, group_b) = (RowGroup::of(a), RowGroup::of(b));
    group_a.cmp(&group_b).then_with(|| match (a.reading(), b.reading()) {
        (Reading::Usage(a, _), Reading::Usage(b, _)) if group_a == RowGroup::Out => {
            let back = |usage: &KnownUsage| usage.back_at.map_or(Timestamp::MAX, Timestamp::from);
            back(a).cmp(&back(b))
        }
        (Reading::Usage(a, _), Reading::Usage(b, _)) if group_a != RowGroup::InUse => {
            a.peak_percent.total_cmp(&b.peak_percent)
        }
        _ => Ordering::Equal,
    })
}

pub(super) fn mark(app: App) -> &'static str {
    match app {
        App::ClaudeDesktop => "○",
        App::ClaudeCode | App::Codex => "●",
    }
}

pub(super) fn short_label(app: App) -> &'static str {
    match app {
        App::ClaudeCode => "code",
        App::ClaudeDesktop => "desktop",
        App::Codex => "codex",
    }
}
