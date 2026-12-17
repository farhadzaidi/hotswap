//! Codex's rollouts: each thread's transcript, where Codex records a turn that reached a usage limit.

use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use serde_json::Value;

use super::transcript::{NoteId, contains};

/// How old a limit marker may be when hotswap finds it by watching the rollouts, not at a turn end. Long
/// enough for a busy daemon to get to it, and short enough that a daemon start, or a rollout written again
/// after a pause, never acts on an old limit.
pub const RECENT: SignedDuration = SignedDuration::from_mins(2);

/// The key of the field that names the limit a turn reached, and `null` otherwise.
const LIMIT_KEY: &[u8] = br#""rate_limit_reached_type":"#;

/// The payload type of the entry that starts a turn.
const TURN_STARTED: &str = "task_started";

/// A limit marker: the entry where Codex recorded that a turn reached a usage limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    /// The entry's `timestamp` as Codex wrote it. It tells this marker from a later one in the same thread,
    /// and stays the same however much the rollout grows after it.
    pub id: NoteId,
    /// When Codex recorded it.
    pub at: Timestamp,
}

impl Marker {
    /// Whether the marker is a limit not handled yet: it isn't the marker the thread last handled.
    pub fn is_new(&self, handled: Option<&NoteId>) -> bool {
        handled != Some(&self.id)
    }

    /// Whether a marker found by watching the rollouts is recent enough to act on.
    pub fn is_recent(&self, now: Timestamp) -> bool {
        now.duration_since(self.at) <= RECENT
    }
}

/// The limit marker of the thread's latest turn in the tail of a rollout. A marker with a turn's start after
/// it belongs to a turn that is over: the thread ran again, so that limit no longer stops it. Only a whole
/// entry counts, so the tail's cut first line, whose text changes as the rollout grows, is never a new
/// marker. Any limit counts, whatever Codex names it, and text that only quotes a marker or a turn's start
/// doesn't.
pub fn latest_marker(tail: &[u8]) -> Option<Marker> {
    match tail.rsplit(|&byte| byte == b'\n').find_map(record)? {
        Record::Limit(marker) => Some(marker),
        Record::TurnStarted => None,
    }
}

/// The latest turn identified by the writer. Never infer ownership from a thread's original creator.
pub fn latest_turn(tail: &[u8]) -> Option<String> {
    for line in tail.rsplit(|&b| b == b'\n') {
        if !std::str::from_utf8(line).ok()?.contains(TURN_STARTED) {
            continue;
        }
        // A partial or unrecognised start must not expose an older turn.
        let entry = serde_json::from_slice::<Entry>(line).ok()?;
        if entry.starts_turn() {
            return entry
                .payload?
                .turn_id
                .as_str()
                .filter(|id| !id.is_empty())
                .map(str::to_owned);
        }
    }
    None
}

/// An entry that bears on whether the latest turn reached a limit.
enum Record {
    Limit(Marker),
    TurnStarted,
}

fn record(line: &[u8]) -> Option<Record> {
    let may_be_limit = may_hold_marker(line);
    // Most lines are neither, and parsing every one of them would be wasted work.
    if !may_be_limit && !contains(line, TURN_STARTED.as_bytes()) {
        return None;
    }
    let entry: Entry = serde_json::from_slice(line).ok()?;
    if entry.starts_turn() {
        return Some(Record::TurnStarted);
    }
    if !may_be_limit {
        return None;
    }
    entry.marker().map(Record::Limit)
}

/// The most of a rollout's first line hotswap reads for its thread. Codex's first entry carries the
/// session's instructions as well as its ID, so it can run to tens of KB.
pub const FIRST_LINE_BYTES: u64 = 256 * 1024;

/// The type of Codex's first entry in a rollout, which names the thread.
const SESSION_META: &str = "session_meta";

/// What a file's name says of the rollout it may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named<'a> {
    /// A rollout of this thread.
    Thread(&'a str),
    /// A file named like a rollout, `rollout-*.jsonl`, whose name doesn't say its thread. Its first line
    /// may.
    Unknown,
    /// No rollout.
    Other,
}

/// What the file's name says of it: a rollout of the thread [`thread_of`] reads, a file named like a rollout
/// whose thread only its first line can say, or no rollout.
pub fn named(file_name: &str) -> Named<'_> {
    match thread_of(file_name) {
        Some(thread) => Named::Thread(thread),
        None if file_name.starts_with(PREFIX) && file_name.ends_with(EXTENSION) => Named::Unknown,
        None => Named::Other,
    }
}

/// The thread a rollout's first line names: Codex's first entry, of type `session_meta`, whose
/// `payload.id` is the thread ID, a UUID. Any other line names none.
pub fn thread_in_first_line(line: &[u8]) -> Option<String> {
    let entry: FirstEntry = serde_json::from_slice(line).ok()?;
    if entry.kind != SESSION_META {
        return None;
    }
    match entry.payload?.id {
        Value::String(id) if is_uuid(&id) => Some(id),
        _ => None,
    }
}

/// Whether a rollout's first line says its thread is a sub-agent another thread spawned: Codex's first entry,
/// of type `session_meta`, with `payload.source.subagent.thread_spawn`. Codex refuses to continue such a thread
/// from outside, and its parent continues it, so hotswap never does. Any other line says it isn't.
pub fn is_subagent_first_line(line: &[u8]) -> bool {
    let Ok(entry) = serde_json::from_slice::<FirstEntry>(line) else {
        return false;
    };
    entry.kind == SESSION_META
        && entry.payload.is_some_and(|payload| {
            payload
                .source
                .get(SUBAGENT_KEY)
                .and_then(|subagent| subagent.get(THREAD_SPAWN_KEY))
                .is_some_and(|spawn| !spawn.is_null())
        })
}

/// The key under `payload.source` of a rollout's first entry that says another agent started the thread.
const SUBAGENT_KEY: &str = "subagent";
/// The key under `subagent` that says another thread spawned this one.
const THREAD_SPAWN_KEY: &str = "thread_spawn";

/// The thread a rollout belongs to, from its file name, `rollout-<time>-<thread id>.jsonl`, where the
/// thread ID is a UUID. Codex may follow the thread ID with `_` and more, as it does for threads its app
/// server runs, which can write several rollouts per thread. Any other file is no rollout.
pub fn thread_of(file_name: &str) -> Option<&str> {
    let stem = file_name.strip_prefix(PREFIX)?.strip_suffix(EXTENSION)?;
    // Neither the time nor the thread ID holds the separator, so the first one ends the thread ID.
    let stem = stem.split_once(SUFFIX_SEPARATOR).map_or(stem, |(named, _)| named);
    let thread = stem.get(stem.len().checked_sub(UUID_LENGTH)?..)?;
    let time = stem.strip_suffix(thread)?.strip_suffix('-')?;
    (!time.is_empty() && is_uuid(thread)).then_some(thread)
}

/// How a rollout's file name starts.
const PREFIX: &str = "rollout-";
/// How a rollout's file name ends.
const EXTENSION: &str = ".jsonl";
/// What separates the thread ID in a rollout's file name from a suffix Codex may add after it.
const SUFFIX_SEPARATOR: char = '_';

const UUID_LENGTH: usize = 36;
/// Where a UUID's hyphens go: between its groups of 8, 4, 4, 4, and 12 hex digits.
const UUID_HYPHENS: [usize; 4] = [8, 13, 18, 23];

fn is_uuid(text: &str) -> bool {
    text.len() == UUID_LENGTH
        && text.bytes().enumerate().all(|(at, byte)| {
            if UUID_HYPHENS.contains(&at) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// Whether the line names a limit: every token count carries the key, mostly as `null`, and parsing each
/// of those would be wasted work.
fn may_hold_marker(line: &[u8]) -> bool {
    line.windows(LIMIT_KEY.len())
        .enumerate()
        .filter(|(_, window)| *window == LIMIT_KEY)
        .any(|(at, _)| !line[at + LIMIT_KEY.len()..].starts_with(b"null"))
        && contains(line, b"\"timestamp\"")
}

#[derive(Deserialize)]
struct Entry {
    timestamp: Option<String>,
    /// Read leniently, as is the payload's type, so an odd value only means the entry is neither.
    #[serde(rename = "type", default)]
    kind: Value,
    payload: Option<Payload>,
}

impl Entry {
    /// Codex's own record of a turn's start: an event, not a message that mentions one.
    fn starts_turn(&self) -> bool {
        self.kind == "event_msg"
            && self
                .payload
                .as_ref()
                .is_some_and(|payload| payload.kind == TURN_STARTED)
    }

    fn marker(self) -> Option<Marker> {
        if self.payload?.rate_limits?.rate_limit_reached_type.is_null() {
            return None;
        }
        let timestamp = self.timestamp?;
        let at = timestamp.parse().ok()?;
        Some(Marker {
            id: NoteId::new(timestamp),
            at,
        })
    }
}

/// A rollout's first entry, read leniently, so an odd value only means it names no thread.
#[derive(Deserialize)]
struct FirstEntry {
    #[serde(rename = "type", default)]
    kind: Value,
    payload: Option<SessionMeta>,
}

#[derive(Deserialize)]
struct SessionMeta {
    #[serde(default)]
    id: Value,
    /// What started the session: a string for most, an object for a spawned sub-agent.
    #[serde(default)]
    source: Value,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type", default)]
    kind: Value,
    #[serde(default)]
    turn_id: Value,
    rate_limits: Option<RateLimits>,
}

#[derive(Deserialize)]
struct RateLimits {
    #[serde(default)]
    rate_limit_reached_type: Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A rollout's end as Codex 0.167 wrote it in the contract check, around a turn that hit a usage
    /// limit: a cut first line, the turn's records, the limit's token count, and the turn's end.
    const FIXTURE: &[u8] = include_bytes!("fixtures/codex-rollout-limit.jsonl");

    fn token_count(timestamp: &str, reached: &str) -> String {
        format!(
            r#"{{"timestamp":"{timestamp}","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"primary":{{"used_percent":100.0}},"rate_limit_reached_type":{reached}}}}}}}"#
        )
    }

    fn marker_at(timestamp: &str) -> Marker {
        Marker {
            id: NoteId::new(timestamp.to_owned()),
            at: timestamp.parse().unwrap(),
        }
    }

    #[test]
    fn the_limit_in_a_real_rollouts_end_is_found_by_its_timestamp() {
        assert_eq!(latest_marker(FIXTURE), Some(marker_at("2026-11-13T06:26:24.589Z")));
    }

    #[test]
    fn any_limit_counts_whatever_codex_names_it() {
        for reached in [
            r#""rate_limit_reached""#,
            r#""workspace_member_credits_depleted""#,
            r#""primary""#,
            r#"{"kind":"secondary"}"#,
            "true",
        ] {
            let line = token_count("2026-11-12T22:32:00Z", reached);
            assert_eq!(
                latest_marker(line.as_bytes()),
                Some(marker_at("2026-11-12T22:32:00Z")),
                "{reached}"
            );
        }
    }

    #[test]
    fn a_token_count_without_a_limit_is_no_marker() {
        assert_eq!(
            latest_marker(token_count("2026-11-12T22:32:00Z", "null").as_bytes()),
            None
        );
        let missing = r#"{"timestamp":"2026-11-12T22:32:00Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{}}}"#;
        assert_eq!(latest_marker(missing.as_bytes()), None);
    }

    #[test]
    fn the_latest_marker_wins() {
        let done = r#"{"timestamp":"2026-11-12T22:40:00Z","type":"event_msg","payload":{"type":"task_complete"}}"#;
        let first = token_count("2026-11-12T22:32:00Z", r#""primary""#);
        let second = token_count("2026-11-12T22:35:00Z", r#""primary""#);
        let tail = [first.as_str(), done, &second, done].join("\n");
        assert_eq!(latest_marker(tail.as_bytes()), Some(marker_at("2026-11-12T22:35:00Z")));
    }

    /// The next turn of the same thread after the limit in [`FIXTURE`], in the shape Codex writes it: its
    /// start, the prompt, a token count without a limit, and its end.
    const NEXT_TURN: &[u8] = include_bytes!("fixtures/codex-rollout-next-turn.jsonl");

    fn turn_started(timestamp: &str) -> String {
        format!(
            r#"{{"timestamp":"{timestamp}","type":"event_msg","payload":{{"type":"task_started","turn_id":"t2"}}}}"#
        )
    }

    #[test]
    fn a_limit_in_a_turn_the_thread_ran_past_no_longer_counts() {
        assert_eq!(latest_marker(&[FIXTURE, NEXT_TURN].concat()), None);
    }

    #[test]
    fn a_limit_after_the_latest_turns_start_counts() {
        let first = token_count("2026-11-12T22:32:00Z", r#""primary""#);
        let second = token_count("2026-11-12T22:35:00Z", r#""primary""#);
        let tail = [first.as_str(), &turn_started("2026-11-12T22:34:00Z"), &second].join("\n");
        assert_eq!(latest_marker(tail.as_bytes()), Some(marker_at("2026-11-12T22:35:00Z")));
        let started_only = [first.as_str(), &turn_started("2026-11-12T22:34:00Z")].join("\n");
        assert_eq!(latest_marker(started_only.as_bytes()), None);
    }

    #[test]
    fn text_quoting_a_turns_start_does_not_end_the_turn() {
        let first = token_count("2026-11-12T22:32:00Z", r#""primary""#);
        let quoted = r#"{"timestamp":"2026-11-12T22:33:00Z","type":"response_item","payload":{"type":"message","text":"{\"type\":\"task_started\"}"}}"#;
        let elsewhere =
            r#"{"timestamp":"2026-11-12T22:33:00Z","type":"response_item","payload":{"type":"task_started"}}"#;
        let tail = [first.as_str(), quoted, elsewhere].join("\n");
        assert_eq!(latest_marker(tail.as_bytes()), Some(marker_at("2026-11-12T22:32:00Z")));
    }

    #[test]
    fn a_marker_cut_at_the_start_of_the_tail_does_not_count() {
        let line = token_count("2026-11-12T22:32:00Z", r#""primary""#);
        assert_eq!(latest_marker(&line.as_bytes()[10..]), None);
    }

    #[test]
    fn a_marker_without_a_readable_timestamp_does_not_count() {
        let line = token_count("2026-11-12T22:32:00Z", r#""primary""#);
        assert_eq!(
            latest_marker(line.replace(r#""timestamp":"2026-11-12T22:32:00Z","#, "").as_bytes()),
            None
        );
        assert_eq!(
            latest_marker(line.replace("2026-11-12T22:32:00Z", "yesterday").as_bytes()),
            None
        );
    }

    #[test]
    fn text_quoting_a_marker_does_not_count() {
        let reply = r#"{"timestamp":"2026-11-12T22:32:00Z","type":"response_item","payload":{"text":"\"rate_limit_reached_type\":\"primary\""}}"#;
        assert_eq!(latest_marker(reply.as_bytes()), None);
        let elsewhere = r#"{"timestamp":"2026-11-12T22:32:00Z","type":"event_msg","payload":{"type":"error","rate_limit_reached_type":"primary"}}"#;
        assert_eq!(latest_marker(elsewhere.as_bytes()), None);
    }

    #[test]
    fn a_marker_counts_until_it_is_the_one_handled() {
        let marker = marker_at("2026-11-12T22:35:00Z");
        assert!(marker.is_new(None));
        assert!(marker.is_new(Some(&NoteId::new("2026-11-12T22:32:00Z".to_owned()))));
        assert!(!marker.is_new(Some(&marker.id)));
    }

    #[test]
    fn a_marker_is_recent_for_two_minutes() {
        let marker = marker_at("2026-11-12T22:32:00Z");
        let after = |seconds| marker.at + SignedDuration::from_secs(seconds);
        assert!(marker.is_recent(after(-5)));
        assert!(marker.is_recent(after(120)));
        assert!(!marker.is_recent(after(121)));
    }

    #[test]
    fn a_rollouts_thread_comes_from_its_file_name() {
        assert_eq!(
            thread_of("rollout-2026-11-12T22-31-58-0199a213-81c0-7800-8aa1-bbab2a035a53.jsonl"),
            Some("0199a213-81c0-7800-8aa1-bbab2a035a53")
        );
    }

    #[test]
    fn a_rollouts_thread_is_the_uuid_after_its_time_whatever_follows_it() {
        assert_eq!(
            thread_of(
                "rollout-2026-12-14T02-14-01-01a2708e-60b0-7f11-989d-d188561db718_01a27366-b91d-7961-b7c9-b654bbc18239.jsonl"
            ),
            Some("01a2708e-60b0-7f11-989d-d188561db718")
        );
        assert_eq!(
            thread_of("rollout-2026-12-14T02-14-01-01a2708e-60b0-7f11-989d-d188561db718_.jsonl"),
            Some("01a2708e-60b0-7f11-989d-d188561db718")
        );
    }

    #[test]
    fn two_rollouts_of_one_thread_name_the_same_thread() {
        for name in [
            "rollout-2026-12-14T02-14-01-01a2708e-60b0-7f11-989d-d188561db718_01a27366-b91d-7961-b7c9-b654bbc18239.jsonl",
            "rollout-2026-12-14T02-14-01-01a2708e-60b0-7f11-989d-d188561db718_01a2737f-0c4e-7a32-8d1e-5f0b6c2d9e41.jsonl",
        ] {
            assert_eq!(thread_of(name), Some("01a2708e-60b0-7f11-989d-d188561db718"), "{name}");
        }
    }

    #[test]
    fn a_file_named_like_a_rollout_without_a_thread_is_left_to_its_first_line() {
        assert_eq!(
            named("rollout-2026-11-12T22-31-58-0199a213-81c0-7800-8aa1-bbab2a035a53_x.jsonl"),
            Named::Thread("0199a213-81c0-7800-8aa1-bbab2a035a53")
        );
        for name in [
            "rollout-2026-11-12T22-31-58-t1.jsonl",
            "rollout-.jsonl",
            "rollout-0199a213.jsonl",
        ] {
            assert_eq!(named(name), Named::Unknown, "{name}");
        }
        for name in [
            "rollout-2026-11-12T22-31-58-0199a213-81c0-7800-8aa1-bbab2a035a53.json",
            "session-2026-11-12T22-31-58-0199a213-81c0-7800-8aa1-bbab2a035a53.jsonl",
            "rollout.jsonl",
            ".DS_Store",
        ] {
            assert_eq!(named(name), Named::Other, "{name}");
        }
    }

    /// The start of a rollout's first line as Codex writes it, around the thread ID.
    fn session_meta(id: &str) -> String {
        format!(
            r#"{{"timestamp":"2026-12-14T02:14:01.512Z","type":"session_meta","payload":{{"id":"{id}","session_id":"{id}","timestamp":"2026-12-14T02:14:01.498Z","cwd":"/home/someone","originator":"codex_app_server","cli_version":"0.177.0"}}}}"#
        )
    }

    #[test]
    fn a_rollouts_first_line_names_its_thread() {
        let line = session_meta("01a2708e-60b0-7f11-989d-d188561db718");
        assert_eq!(
            thread_in_first_line(line.as_bytes()).as_deref(),
            Some("01a2708e-60b0-7f11-989d-d188561db718")
        );
        let ended = format!("{line}\r");
        assert_eq!(
            thread_in_first_line(ended.as_bytes()).as_deref(),
            Some("01a2708e-60b0-7f11-989d-d188561db718")
        );
    }

    #[test]
    fn a_first_line_that_isnt_codexs_session_meta_names_no_thread() {
        let id = "01a2708e-60b0-7f11-989d-d188561db718";
        let meta = session_meta(id);
        for line in [
            meta.replace("session_meta", "response_item"),
            meta.replace(&format!(r#""id":"{id}","#), ""),
            meta.replace(&format!(r#""id":"{id}""#), r#""id":"t1""#),
            meta.replace(&format!(r#""id":"{id}""#), r#""id":7"#),
            meta[..meta.len() / 2].to_owned(),
            format!(r#"{{"type":"session_meta","payload":"{id}"}}"#),
            format!(r#"{{"type":"event_msg","payload":{{"type":"session_meta","id":"{id}"}}}}"#),
            String::new(),
        ] {
            assert_eq!(thread_in_first_line(line.as_bytes()), None, "{line}");
        }
    }

    /// A sub-agent's first line as Codex writes it: its `source` names the thread that spawned it.
    fn subagent_meta(id: &str, parent: &str) -> String {
        session_meta(id).replace(
            r#""cwd":"#,
            &format!(
                r#""source":{{"subagent":{{"thread_spawn":{{"parent_thread_id":"{parent}","depth":1,"agent_nickname":"helper"}}}}}},"cwd":"#
            ),
        )
    }

    #[test]
    fn a_rollout_spawned_by_another_thread_is_a_subagent() {
        let id = "01a2766d-1d2c-7b30-9f6e-1c2b3a4d5e6f";
        let line = subagent_meta("01a2708e-60b0-7f11-989d-d188561db718", id);
        assert!(is_subagent_first_line(line.as_bytes()));
        assert_eq!(
            thread_in_first_line(line.as_bytes()).as_deref(),
            Some("01a2708e-60b0-7f11-989d-d188561db718"),
            "a sub-agent's first line still names its own thread"
        );
    }

    #[test]
    fn a_rollout_no_thread_spawned_is_no_subagent() {
        let id = "01a2708e-60b0-7f11-989d-d188561db718";
        let meta = session_meta(id);
        let subagent = subagent_meta(id, "01a2766d-1d2c-7b30-9f6e-1c2b3a4d5e6f");
        for line in [
            meta.clone(),
            meta.replace(r#""cwd":"#, r#""source":"cli","cwd":"#),
            meta.replace(r#""cwd":"#, r#""source":{"subagent":"review"},"cwd":"#),
            meta.replace(r#""cwd":"#, r#""source":{"subagent":{"thread_spawn":null}},"cwd":"#),
            subagent.replace("session_meta", "response_item"),
            subagent.replace("thread_spawn", "other"),
            subagent[..subagent.len() / 2].to_owned(),
            String::new(),
        ] {
            assert!(!is_subagent_first_line(line.as_bytes()), "{line}");
        }
    }

    #[test]
    fn other_files_are_no_rollouts() {
        for name in [
            "rollout-2026-11-12T22-31-58-0199a213-81c0-7800-8aa1-bbab2a035a53.json",
            "session-2026-11-12T22-31-58-0199a213-81c0-7800-8aa1-bbab2a035a53.jsonl",
            "rollout-0199a213-81c0-7800-8aa1-bbab2a035a53.jsonl",
            "rollout-2026-11-12T22-31-58-t1.jsonl",
            "rollout-2026-11-12T22-31-58-0199a213x81c0-7800-8aa1-bbab2a035a53.jsonl",
            "rollout-2026-11-12T22-31-58-0199a213-81c0-7800-8aa1-bbab2a035a5g.jsonl",
            "rollout-2026-11-12T22-31-58-0199a213-81c0-7800-8aa1-bbab2a035a53_suffix.json",
            "rollout-2026-11-12T22-31-58-0199a213-81c0-7800-8aa1-bbab2a035a5_3.jsonl",
            "rollout-0199a213-81c0-7800-8aa1-bbab2a035a53_01a27366-b91d-7961-b7c9-b654bbc18239.jsonl",
            "rollout-2026-11-12T22-31-58-t1_0199a213-81c0-7800-8aa1-bbab2a035a53.jsonl",
            "rollout-2026-11-12T22-31-58-0199a213-81c0-7800-8aa1-bbab2a035a53x01a27366.jsonl",
            "2026",
        ] {
            assert_eq!(thread_of(name), None, "{name}");
        }
    }
}
