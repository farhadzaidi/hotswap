//! The orchestrator: the background session on the remote config that you open from the Claude app. Its
//! job text, the `claude` arguments that start and wake it, and the minute check that restarts it.

use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use super::command::{BACKGROUND_FLAG, NAME_FLAG, PERMISSION_MODE_FLAG, REMOTE_CONTROL_FLAG, RESUME_FLAG};
use super::setup::{PermissionMode, RemoteSettings};
use crate::model::{JobId, SessionId};
use crate::time::shift;

/// How often the daemon checks the orchestrator.
pub const CHECK_EVERY: SignedDuration = SignedDuration::from_mins(1);

/// How often the daemon checks Claude Code's background processes. Their sessions die about a minute after
/// such a process does, so this leaves time to start it again.
pub const BACKGROUND_PROCESS_CHECK_EVERY: SignedDuration = SignedDuration::from_secs(15);

/// When the orchestrator's limit resets, if no reading says: the length of the 5-hour window.
pub const LIMIT_FALLBACK: SignedDuration = SignedDuration::from_hours(5);

/// A check this much later than due means the machine slept.
const LATE: SignedDuration = SignedDuration::from_mins(1);

/// How long it may go without a Remote Control connection, idle or busy.
const OFFLINE_LIMIT: SignedDuration = SignedDuration::from_mins(2);
const BUSY_OFFLINE_LIMIT: SignedDuration = SignedDuration::from_mins(15);

/// A run shorter than this counts as a quick run; a start that shows no session this long has failed.
const QUICK_RUN: SignedDuration = SignedDuration::from_mins(1);

/// The delay before a restart after a run ended, and the longest after quick runs in a row.
const FIRST_DELAY: SignedDuration = SignedDuration::from_secs(10);
const LONGEST_DELAY: SignedDuration = SignedDuration::from_mins(5);

/// The orchestrator's job: what it is for, the commands it runs, how it replies, and what it must never do.
/// Claude Code keeps a background conversation's system prompt from its first start, so this text is fixed
/// per conversation, and a new one starts a new conversation.
pub const JOB: &str = "You are the remote orchestrator, a Claude Code session that hotswap keeps running on \
     this machine. The person reaches the machine from the Claude app through you. What you can do: list the \
     sessions on this machine with `hotswap remote`; make a session remote with `hotswap remote <session>`, \
     then give its link; make one local again with `hotswap remote off <session>`; start a new remote session \
     in a folder with `hotswap remote new <folder>`. How to reply: trust hotswap's output; don't poll or check \
     again, and don't guess. Answer in one or two lines, with the link when there is one, for example \
     \"Done. fix-login is remote: <link>\". If hotswap reports a problem, relay what it said and its next \
     step. Never stop yourself, never run `hotswap remote off` without a session, and never run `hotswap \
     remote remove`.";

/// The first message of a new conversation.
pub const FIRST_MESSAGE: &str = "[hotswap] hotswap started you as the remote orchestrator. Reply only: ready.";

/// The message a restart sends.
pub const RESTART_MESSAGE: &str = "[hotswap] hotswap restarted this session. If you were writing an answer, \
     finish it. Otherwise reply only: ready.";

/// The message after the remote account's usage limit reset.
pub const LIMIT_MESSAGE: &str = "[hotswap] The usage limit on this account has reset. If a message went \
     unanswered because of the limit, answer it now. Otherwise reply only: ready.";

/// A short, stable hash of the job text, kept with the conversation: FNV-1a, which needs no crate and gives
/// the same value on every build and OS.
pub fn job_hash(job: &str) -> String {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = FNV_OFFSET_BASIS;
    for byte in job.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    format!("{hash:016x}")
}

/// What a conversation was started with: a new folder or job needs a new conversation, a new mode or title
/// only new flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    pub folder: PathBuf,
    pub job_hash: String,
    pub mode: PermissionMode,
    pub title: String,
}

impl Conversation {
    pub fn of(settings: &RemoteSettings) -> Self {
        Self {
            folder: settings.folder.clone(),
            job_hash: job_hash(JOB),
            mode: settings.mode,
            title: settings.title.clone(),
        }
    }
}

/// The arguments that start a new conversation, in the orchestrator's folder on the remote config. Both
/// names are the same text: Claude Code keeps only `--name` for the session's later starts.
pub fn start_args(settings: &RemoteSettings) -> Vec<String> {
    let mut args = flagged(settings);
    args.extend([
        "--append-system-prompt".to_owned(),
        JOB.to_owned(),
        FIRST_MESSAGE.to_owned(),
    ]);
    args
}

/// The arguments that wake the conversation `id` with `message`. With no other flag, Claude Code keeps the
/// session's own saved flags; any flag would start a copy under a new ID.
pub fn wake_args(id: &SessionId, message: &str) -> Vec<String> {
    [BACKGROUND_FLAG, RESUME_FLAG, id.as_str(), message]
        .map(str::to_owned)
        .to_vec()
}

/// The arguments that resume the conversation `id` with new flags, once its job record is removed.
pub fn reflag_args(id: &SessionId, settings: &RemoteSettings, message: &str) -> Vec<String> {
    let mut args = flagged(settings);
    args.splice(1..1, [RESUME_FLAG.to_owned(), id.to_string()]);
    args.push(message.to_owned());
    args
}

fn flagged(settings: &RemoteSettings) -> Vec<String> {
    let title = settings.title.as_str();
    [
        BACKGROUND_FLAG,
        REMOTE_CONTROL_FLAG,
        title,
        NAME_FLAG,
        title,
        PERMISSION_MODE_FLAG,
        settings.mode.as_str(),
    ]
    .map(str::to_owned)
    .to_vec()
}

/// How setup (or a move) brings the orchestrator up to what the settings say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Start a new conversation, after retiring the old one when there is one.
    New,
    /// Stop it, remove its job record, and resume the same conversation with the new flags.
    Reflag,
    /// The conversation is right: wake it if it doesn't run.
    Keep,
}

/// What to do with the conversation `record` keeps, for `settings`.
pub fn plan(record: &OrchestratorRecord, settings: &RemoteSettings) -> Plan {
    let wanted = Conversation::of(settings);
    match &record.conversation {
        Some(had) if record.job.is_some() && had.folder == wanted.folder && had.job_hash == wanted.job_hash => {
            if had.mode == wanted.mode && had.title == wanted.title {
                Plan::Keep
            } else {
                Plan::Reflag
            }
        }
        _ => Plan::New,
    }
}

/// Why the daemon restarts the orchestrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestartReason {
    /// Its process is gone.
    Gone,
    /// It has had no Remote Control connection for too long.
    Offline,
    /// The machine slept, which can leave a connection that looks alive but isn't.
    Slept,
    /// Its usage limit reset.
    LimitReset,
}

impl RestartReason {
    /// The message the restart sends.
    pub fn message(self) -> &'static str {
        match self {
            Self::LimitReset => LIMIT_MESSAGE,
            Self::Gone | Self::Offline | Self::Slept => RESTART_MESSAGE,
        }
    }

    /// Why it restarts, for the log.
    pub fn why(self) -> &'static str {
        match self {
            Self::Gone => "its process is gone",
            Self::Offline => "Remote Control is not connected",
            Self::Slept => "the machine slept",
            Self::LimitReset => "its usage limit reset",
        }
    }

    /// Whether the session runs and has to be stopped first.
    pub fn stops_first(self) -> bool {
        self != Self::Gone
    }
}

/// A restart the daemon made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restart {
    pub at: Timestamp,
    pub reason: RestartReason,
}

/// What the daemon remembers of the orchestrator across its starts and its own restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrchestratorRecord {
    /// Whether it should run: from setup or a move until `remote off` stops it.
    pub wanted: bool,
    /// Its background job ID, which finds its status file and its job record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<JobId>,
    /// Its conversation's session ID, which its restarts resume.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation: Option<Conversation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_start: Option<Timestamp>,
    /// Runs in a row that ended within a minute of their start.
    pub quick_runs: u32,
    /// Whether a check found its session since its last start.
    pub seen: bool,
    /// Since when its process has been gone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gone_since: Option<Timestamp>,
    /// Since when the checks have seen no connection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offline_since: Option<Timestamp>,
    /// A restart that waits for it to be idle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restart_when_idle: Option<RestartReason>,
    /// Its Remote Control session, last seen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_check: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_restart: Option<Restart>,
    /// When its usage limit resets, after a turn of its own failed at the limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_until: Option<Timestamp>,
}

impl OrchestratorRecord {
    /// The record after a start at `now` as job `job` when known, of the conversation `session_id` when known: a new
    /// conversation's ID shows in its job record or status file once Claude Code has written them.
    #[must_use]
    pub fn started(
        &self,
        now: Timestamp,
        job: Option<JobId>,
        session_id: Option<SessionId>,
        conversation: Conversation,
    ) -> Self {
        Self {
            wanted: true,
            job,
            session_id,
            conversation: Some(conversation),
            last_start: Some(now),
            quick_runs: self.quick_runs,
            last_check: self.last_check,
            last_restart: self.last_restart,
            limit_until: self.limit_until,
            ..Self::default()
        }
    }

    /// The record after a restart at `now` woke the same conversation as job `job` when known.
    #[must_use]
    pub fn restarted(&self, now: Timestamp, job: Option<JobId>) -> Self {
        Self {
            job,
            last_start: Some(now),
            seen: false,
            gone_since: None,
            offline_since: None,
            connection: None,
            ..self.clone()
        }
    }

    /// The record once it is stopped on purpose: it keeps its conversation, which a later start wakes.
    #[must_use]
    pub fn stopped(&self) -> Self {
        Self {
            job: self.job.clone(),
            session_id: self.session_id.clone(),
            conversation: self.conversation.clone(),
            last_restart: self.last_restart,
            ..Self::default()
        }
    }
}

/// What the orchestrator's session was doing, from the `status` of its status file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Idle,
    Busy,
    /// Anything else, such as waiting on a prompt.
    Other,
}

impl Activity {
    pub fn of(status: &str) -> Self {
        match status {
            "idle" => Self::Idle,
            "busy" => Self::Busy,
            _ => Self::Other,
        }
    }
}

/// The orchestrator's session as a check found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen<'a> {
    pub activity: Activity,
    /// Its Remote Control session, while connected.
    pub connection: Option<&'a str>,
}

/// The minute check of the session found, or `None` when none was: the record after it, and the restart it
/// calls for now.
pub fn check(
    record: &OrchestratorRecord,
    seen: Option<Seen>,
    now: Timestamp,
) -> (OrchestratorRecord, Option<RestartReason>) {
    let mut next = record.clone();
    if record
        .last_check
        .is_some_and(|last| now > shift(shift(last, CHECK_EVERY), LATE))
    {
        next.restart_when_idle = Some(RestartReason::Slept);
    }
    next.last_check = Some(now);
    let activity = seen.map(|seen| seen.activity);
    if let Some(Seen { connection, .. }) = seen {
        next.seen = true;
        next.gone_since = None;
        if let Some(connection) = connection {
            next.offline_since = None;
            next.connection = Some(connection.to_owned());
        } else {
            next.offline_since.get_or_insert(now);
            next.connection = None;
        }
    } else {
        // Never shown since its start: give the start a minute before calling it gone.
        let started_long_ago = record.last_start.is_none_or(|start| now >= shift(start, QUICK_RUN));
        if (record.seen || started_long_ago) && next.gone_since.is_none() {
            next.gone_since = Some(now);
            // A run no check ever saw ended before the first check, about a minute after its start.
            next.quick_runs = if record.seen {
                0
            } else {
                record.quick_runs.saturating_add(1)
            };
        }
        next.connection = None;
        next.offline_since = None;
    }
    let idle = activity == Some(Activity::Idle);
    let restart = if let Some(gone) = next.gone_since {
        (now >= shift(gone, delay(next.quick_runs))).then_some(RestartReason::Gone)
    } else if next.limit_until.is_some_and(|until| now >= until) && idle {
        Some(RestartReason::LimitReset)
    } else if next.offline_since.is_some_and(|since| {
        let limit = if activity == Some(Activity::Busy) {
            BUSY_OFFLINE_LIMIT
        } else {
            OFFLINE_LIMIT
        };
        now >= shift(since, limit)
    }) {
        Some(RestartReason::Offline)
    } else if idle {
        next.restart_when_idle
    } else {
        None
    };
    if let Some(reason) = restart {
        next.restart_when_idle = None;
        if reason == RestartReason::LimitReset || next.limit_until.is_some_and(|until| now >= until) {
            next.limit_until = None;
        }
        next.last_restart = Some(Restart { at: now, reason });
    }
    (next, restart)
}

/// When a gone orchestrator is due its restart, so the daemon looks again then rather than at its next
/// minute check.
pub fn restart_due(record: &OrchestratorRecord) -> Option<Timestamp> {
    record.gone_since.map(|gone| shift(gone, delay(record.quick_runs)))
}

/// 10 seconds after a run ends, doubling for each quick run before it, up to 5 minutes.
fn delay(quick_runs: u32) -> SignedDuration {
    // Both steps saturate, so any number of quick runs ends at the longest delay.
    FIRST_DELAY
        .saturating_mul(2_i32.saturating_pow(quick_runs))
        .min(LONGEST_DELAY)
}

/// The orchestrator's link in the Claude app.
pub fn link(connection: &str) -> String {
    format!("https://claude.ai/code/{connection}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::UNIX_EPOCH + SignedDuration::from_secs(seconds)
    }

    fn settings() -> RemoteSettings {
        RemoteSettings {
            folder: PathBuf::from("/src/orchestrator"),
            mode: PermissionMode::AcceptEdits,
            title: "Remote orchestrator".into(),
        }
    }

    fn running(start: i64) -> OrchestratorRecord {
        OrchestratorRecord::default().started(
            at(start),
            Some("0f3c9a21".into()),
            Some("0f3c9a21-x".into()),
            Conversation::of(&settings()),
        )
    }

    fn idle(connection: Option<&str>) -> Seen<'_> {
        Seen {
            activity: Activity::Idle,
            connection,
        }
    }

    fn busy(connection: Option<&str>) -> Seen<'_> {
        Seen {
            activity: Activity::Busy,
            connection,
        }
    }

    const NONE: Option<Seen<'static>> = None;

    #[test]
    fn a_new_conversation_starts_with_the_job_and_both_names_the_same() {
        let args = start_args(&settings());
        assert_eq!(
            args[..7],
            [
                "--bg",
                "--remote-control",
                "Remote orchestrator",
                "--name",
                "Remote orchestrator",
                "--permission-mode",
                "acceptEdits"
            ]
        );
        assert_eq!(args[7], "--append-system-prompt");
        assert_eq!(args[8], JOB);
        assert_eq!(args[9], FIRST_MESSAGE);
    }

    #[test]
    fn a_wake_passes_no_flag_and_a_reflag_passes_them_all() {
        assert_eq!(wake_args(&"id-1".into(), "hi"), ["--bg", "--resume", "id-1", "hi"]);
        let reflag = reflag_args(&"id-1".into(), &settings(), "hi");
        assert_eq!(reflag[..3], ["--bg", "--resume", "id-1"]);
        assert!(reflag.contains(&"--permission-mode".to_owned()));
        assert!(!reflag.contains(&"--append-system-prompt".to_owned()));
        assert_eq!(reflag.last().map(String::as_str), Some("hi"));
    }

    #[test]
    fn the_job_hash_is_stable_and_tells_texts_apart() {
        assert_eq!(job_hash(""), "cbf29ce484222325");
        assert_eq!(job_hash("a"), "af63dc4c8601ec8c");
        assert_ne!(job_hash(JOB), job_hash("another job"));
    }

    #[test]
    fn a_new_folder_or_job_starts_a_new_conversation_and_a_new_mode_or_title_new_flags() {
        assert_eq!(plan(&OrchestratorRecord::default(), &settings()), Plan::New);
        let record = running(0);
        assert_eq!(plan(&record, &settings()), Plan::Keep);
        let moved = RemoteSettings {
            folder: PathBuf::from("/src/other"),
            ..settings()
        };
        assert_eq!(plan(&record, &moved), Plan::New);
        let titled = RemoteSettings {
            title: "Phone".into(),
            ..settings()
        };
        assert_eq!(plan(&record, &titled), Plan::Reflag);
        let mut old_job = running(0);
        if let Some(conversation) = old_job.conversation.as_mut() {
            conversation.job_hash = job_hash("an older job");
        }
        assert_eq!(plan(&old_job, &settings()), Plan::New);
    }

    #[test]
    fn a_status_reads_as_idle_busy_or_anything_else() {
        assert_eq!(Activity::of("idle"), Activity::Idle);
        assert_eq!(Activity::of("busy"), Activity::Busy);
        assert_eq!(Activity::of("waiting"), Activity::Other);
    }

    #[test]
    fn a_connected_orchestrator_is_left_alone_and_keeps_its_link() {
        let (record, restart) = check(&running(0), Some(idle(Some("session_01"))), at(60));
        assert_eq!(restart, None);
        assert_eq!(record.connection.as_deref(), Some("session_01"));
        assert_eq!(link("session_01"), "https://claude.ai/code/session_01");
    }

    #[test]
    fn a_gone_orchestrator_restarts_after_ten_seconds_doubling_after_quick_runs() {
        let (record, _) = check(&running(0), Some(idle(Some("s"))), at(120));
        let (record, restart) = check(&record, NONE, at(180));
        assert_eq!(
            (restart, record.gone_since, record.quick_runs),
            (None, Some(at(180)), 0)
        );
        let (record, restart) = check(&record, NONE, at(190));
        assert_eq!(restart, Some(RestartReason::Gone));
        assert_eq!(
            record.last_restart.map(|restart| restart.reason),
            Some(RestartReason::Gone)
        );

        // Runs that no check saw, gone by the first check a minute after their start.
        let conversation = Conversation::of(&settings());
        let quick = record.started(at(1000), Some("j".into()), Some("s".into()), conversation.clone());
        let (record, restart) = check(&quick, NONE, at(1060));
        assert_eq!((restart, record.quick_runs), (None, 1));
        let (_, restart) = check(&record, NONE, at(1070));
        assert_eq!(restart, None, "a quick run waits 20 seconds");
        let (record, restart) = check(&record, NONE, at(1080));
        assert_eq!(restart, Some(RestartReason::Gone));

        let again = record.started(at(1080), Some("j".into()), Some("s".into()), conversation);
        let (record, _) = check(&again, NONE, at(1140));
        assert_eq!(record.quick_runs, 2);
        let (_, restart) = check(&record, NONE, at(1170));
        assert_eq!(restart, None, "a second one waits 40 seconds");
        let (_, restart) = check(&record, NONE, at(1180));
        assert_eq!(restart, Some(RestartReason::Gone));
    }

    #[test]
    fn the_restart_delay_stops_doubling_at_five_minutes() {
        assert_eq!(
            delay(5),
            SignedDuration::from_mins(5),
            "320 seconds, cut to five minutes"
        );
        assert_eq!(delay(40), SignedDuration::from_mins(5));
        assert_eq!(delay(u32::MAX), SignedDuration::from_mins(5));
    }

    #[test]
    fn a_start_that_never_shows_gets_a_minute() {
        let (record, restart) = check(&running(0), NONE, at(30));
        assert_eq!((restart, record.gone_since), (None, None));
        let (record, _) = check(&record, NONE, at(60));
        assert_eq!(record.gone_since, Some(at(60)));
    }

    #[test]
    fn an_orchestrator_offline_for_two_minutes_restarts_and_a_busy_one_after_fifteen() {
        let (record, _) = check(&running(0), Some(idle(None)), at(60));
        let (_, restart) = check(&record, Some(idle(None)), at(180));
        assert_eq!(restart, Some(RestartReason::Offline));
        let mut record = running(0);
        for minute in 1..16 {
            let (next, restart) = check(&record, Some(busy(None)), at(minute * 60));
            assert_eq!(restart, None, "minute {minute}");
            record = next;
        }
        let (_, restart) = check(&record, Some(busy(None)), at(16 * 60));
        assert_eq!(restart, Some(RestartReason::Offline));
    }

    #[test]
    fn a_late_check_restarts_it_once_it_is_idle() {
        let (record, _) = check(&running(0), Some(idle(Some("s"))), at(60));
        let (record, restart) = check(&record, Some(busy(Some("s"))), at(3660));
        assert_eq!((restart, record.restart_when_idle), (None, Some(RestartReason::Slept)));
        let (record, restart) = check(&record, Some(idle(Some("s"))), at(3720));
        assert_eq!(restart, Some(RestartReason::Slept));
        assert_eq!(record.restart_when_idle, None);
    }

    #[test]
    fn after_its_limit_resets_it_restarts_once_idle_with_the_limit_message() {
        let record = OrchestratorRecord {
            limit_until: Some(at(600)),
            ..running(0)
        };
        let (record, restart) = check(&record, Some(idle(Some("s"))), at(540));
        assert_eq!(restart, None);
        let (record, restart) = check(&record, Some(busy(Some("s"))), at(600));
        assert_eq!(restart, None);
        let (record, restart) = check(&record, Some(idle(Some("s"))), at(660));
        assert_eq!(restart, Some(RestartReason::LimitReset));
        assert_eq!(record.limit_until, None);
        assert_eq!(RestartReason::LimitReset.message(), LIMIT_MESSAGE);
        assert!(!RestartReason::Gone.stops_first());
    }

    #[test]
    fn stopping_it_keeps_its_conversation_but_not_its_checks() {
        let (record, _) = check(&running(0), Some(idle(Some("s"))), at(60));
        let stopped = record.stopped();
        assert!(!stopped.wanted);
        assert_eq!(stopped.session_id, record.session_id);
        assert_eq!(stopped.conversation, record.conversation);
        assert_eq!(stopped.connection, None);
    }
}
