//! Reading Claude Code session transcripts: usage limits, and what happened after a hook started.
//!
//! Claude Code sometimes ends a turn at a usage limit by adding a note to the session instead of
//! failing the turn. Codex records a marker in its rollout instead ([`super::rollout`]).

use jiff::Timestamp;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::hook::HookEvent;

/// How much of the end of a transcript to read.
pub const TAIL_BYTES: u64 = 200 * 1024;

const LIMIT_NOTE: &str = "[Usage limit reached";
const CLEAR_NOTE: &str = "[Earlier usage-limit notes no longer apply";
const NOTE_TAG: &str = "\"usageLimitNote\"";

/// What Claude Code records when a change of login stops its own automatic continue: "Automatic continue
/// stopped · your login changed or ended · send a prompt to continue".
const LOGIN_CHANGED: &str = "your login changed";

const USER: &str = "user";
const ASSISTANT: &str = "assistant";
const SYSTEM: &str = "system";
const TOOL_RESULT: &str = "tool_result";

/// Identifies a usage-limit note or a Codex limit marker, so each is handled once. It holds no
/// conversation text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NoteId(String);

impl NoteId {
    pub(super) fn new(id: String) -> Self {
        Self(id)
    }
}

/// The usage-limit notes in a Claude Code transcript's tail that still apply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notes {
    /// The latest limit note that no later note cleared.
    pub limit: Option<NoteId>,
    /// The latest note that the 5-hour window is nearly used, unless a later limit or clearing note
    /// followed it.
    pub near_limit: Option<NoteId>,
}

/// The notes in the tail of a Claude Code transcript that still apply.
///
/// The tail holds one JSON entry per line, and its first line may be cut. Claude Code tags its notes with
/// `usageLimitNote`, and the tag decides, because Claude Code can take a note's text from the server. An
/// entry without a known tag is judged by its text. A note is identified by its `uuid`, else its
/// `timestamp`.
pub fn notes(tail: &[u8]) -> Notes {
    let mut notes = Notes::default();
    for line in tail.split(|&byte| byte == b'\n') {
        // Most lines can't hold a note, and parsing every one of them would be wasted work.
        if ![NOTE_TAG, LIMIT_NOTE, CLEAR_NOTE]
            .iter()
            .any(|needle| contains(line, needle.as_bytes()))
        {
            continue;
        }
        let Ok(entry) = serde_json::from_slice::<Entry>(line) else {
            continue;
        };
        match entry.meaning() {
            Some(Meaning::Limit) => {
                notes = Notes {
                    limit: entry.id(),
                    near_limit: None,
                };
            }
            Some(Meaning::NearLimit) => notes.near_limit = entry.id(),
            Some(Meaning::Clear) => notes = Notes::default(),
            None => {}
        }
    }
    notes
}

/// What an entry means for the session's usage limit.
enum Meaning {
    /// The session reached its usage limit.
    Limit,
    /// The session's 5-hour window is nearly used.
    NearLimit,
    /// Earlier notes no longer apply.
    Clear,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "isMeta", default)]
    is_meta: bool,
    /// Claude Code's own tag for a usage-limit note. Read leniently, so an odd value leaves the text to
    /// decide rather than losing the line.
    #[serde(rename = "usageLimitNote", default)]
    tag: Value,
    message: Option<Message>,
    uuid: Option<String>,
    timestamp: Option<String>,
}

impl Entry {
    fn id(&self) -> Option<NoteId> {
        self.uuid.clone().or_else(|| self.timestamp.clone()).map(NoteId)
    }

    fn meaning(&self) -> Option<Meaning> {
        // Only a meta entry from the user is a note, so tool output or a reply that quotes one isn't.
        let is_note = self.kind.as_deref() == Some("user") && self.is_meta;
        match self.tag.as_str() {
            // Added when the account reached its limit, so the turn wraps up in a grace window.
            Some("wrap_up") => is_note.then_some(Meaning::Limit),
            // Added when the grace window ends: the notes before it no longer apply.
            Some("release") => Some(Meaning::Clear),
            // Added when the 5-hour window is nearly used. The account still has room, so it is no limit,
            // and nothing before it stops applying.
            Some("near_limit") => is_note.then_some(Meaning::NearLimit),
            _ => {
                let text = self.text()?;
                if text.starts_with(CLEAR_NOTE) {
                    Some(Meaning::Clear)
                } else {
                    (is_note && text.starts_with(LIMIT_NOTE)).then_some(Meaning::Limit)
                }
            }
        }
    }

    fn text(&self) -> Option<&str> {
        match &self.message.as_ref()?.content {
            Content::Text(text) => Some(text),
            Content::Blocks(_) | Content::Other(_) => None,
        }
    }
}

/// When Claude Code last recorded, in `added`, that a change of login stopped its own automatic continue:
/// a `system` entry whose content says so, by its `timestamp`. `added` is a transcript from some point on,
/// one JSON entry per line, and its first line may be cut.
pub fn login_changed_at(added: &[u8]) -> Option<Timestamp> {
    lines(added)
        .filter(|line| contains(line, LOGIN_CHANGED.as_bytes()))
        .filter_map(|line| serde_json::from_slice::<TurnEntry>(line).ok())
        .filter(|entry| {
            entry.kind.as_deref() == Some(SYSTEM)
                && matches!(&entry.content, Some(Content::Text(text)) if text.contains(LOGIN_CHANGED))
        })
        .filter_map(|entry| entry.timestamp?.parse::<Timestamp>().ok())
        .max()
}

/// Whether the session ran a turn in `added`, the transcript from where it ended when the hook `event`
/// reached the daemon. The turn must end in a reply, not an API error, since a failed turn left the
/// session where it was:
/// - after a `StopFailure`, the latest model entry is such a reply;
/// - after a `Stop`, an entry that starts a turn comes first, then such a reply. The turn that just ended
///   can write its own last replies after its `Stop` hook started, and no entry that starts a turn comes
///   before those.
pub fn ran_turn(added: &[u8], event: HookEvent) -> bool {
    let entries: Vec<TurnEntry> = lines(added)
        .filter(|line| contains(line, USER.as_bytes()) || contains(line, ASSISTANT.as_bytes()))
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect();
    let after = match event {
        HookEvent::StopFailure => &entries[..],
        HookEvent::Stop => match entries.iter().position(TurnEntry::starts_turn) {
            Some(start) => &entries[start + 1..],
            None => return false,
        },
    };
    after
        .iter()
        .rfind(|entry| entry.kind.as_deref() == Some(ASSISTANT))
        .is_some_and(|reply| !reply.api_error)
}

fn lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split(|&byte| byte == b'\n')
}

/// An entry as far as the turn rules read it.
#[derive(Deserialize)]
struct TurnEntry {
    #[serde(rename = "type")]
    kind: Option<String>,
    /// A `system` entry's text.
    content: Option<Content>,
    message: Option<Message>,
    #[serde(rename = "isApiErrorMessage", default)]
    api_error: bool,
    timestamp: Option<String>,
}

impl TurnEntry {
    /// A prompt, a task notification, or Claude Code's own automatic continue starts a turn. A tool result
    /// is a `user` entry too, but it belongs to the turn that called the tool.
    fn starts_turn(&self) -> bool {
        self.kind.as_deref() == Some(USER)
            && !matches!(
                self.message.as_ref().map(|message| &message.content),
                Some(Content::Blocks(blocks)) if blocks.iter().all(|block| block.kind.as_deref() == Some(TOOL_RESULT))
            )
    }
}

#[derive(Deserialize)]
struct Message {
    content: Content,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<Block>),
    Other(IgnoredAny),
}

/// A block of a message's content, as far as its type.
#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type")]
    kind: Option<String>,
}

pub(super) fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A transcript's end as Claude Code 2.1.319 wrote it in the contract check, in a grace window: a tool
    /// result, the wrap-up note with its tag, the reply, and the turn's end.
    const FIXTURE: &[u8] = include_bytes!("fixtures/claude-code-usage-limit-note.jsonl");

    fn note(uuid: &str) -> String {
        format!(
            r#"{{"type":"user","isMeta":true,"uuid":"{uuid}","timestamp":"2026-11-07T12:00:00Z","message":{{"role":"user","content":"[Usage limit reached. Your limit resets at 3pm.]"}}}}"#
        )
    }

    /// A note tagged as Claude Code 2.1.319 tags it, with text the server chose.
    fn tagged(uuid: &str, tag: &str) -> String {
        format!(
            r#"{{"type":"user","message":{{"role":"user","content":"[Served text the server chose.]"}},"isMeta":true,"turnCompanion":true,"usageLimitNote":"{tag}","uuid":"{uuid}","timestamp":"2026-11-07T12:00:00Z"}}"#
        )
    }

    fn clear() -> &'static str {
        r#"{"type":"user","isMeta":true,"uuid":"c1","message":{"role":"user","content":"[Earlier usage-limit notes no longer apply.]"}}"#
    }

    fn reply(text: &str) -> String {
        format!(
            r#"{{"type":"assistant","uuid":"r1","message":{{"role":"assistant","content":[{{"type":"text","text":"{text}"}}]}}}}"#
        )
    }

    fn latest_limit_note(tail: &[u8]) -> Option<NoteId> {
        notes(tail).limit
    }

    fn tail(lines: &[&str]) -> Vec<u8> {
        lines.join("\n").into_bytes()
    }

    fn id(s: &str) -> NoteId {
        NoteId(s.to_owned())
    }

    #[test]
    fn the_wrap_up_note_in_a_real_transcript_is_found() {
        assert_eq!(
            latest_limit_note(FIXTURE),
            Some(id("24d11817-71cf-4527-8c29-fe180ce3af46"))
        );
    }

    #[test]
    fn a_meta_user_note_is_found_by_its_uuid() {
        assert_eq!(latest_limit_note(&tail(&[&reply("hi"), &note("n1")])), Some(id("n1")));
    }

    #[test]
    fn a_note_without_a_uuid_is_found_by_its_timestamp() {
        let line = note("x").replace(r#""uuid":"x","#, "");
        assert_eq!(latest_limit_note(line.as_bytes()), Some(id("2026-11-07T12:00:00Z")));
    }

    #[test]
    fn the_latest_note_wins() {
        assert_eq!(
            latest_limit_note(&tail(&[&note("n1"), &reply("ok"), &note("n2")])),
            Some(id("n2"))
        );
    }

    #[test]
    fn a_later_clearing_note_cancels_earlier_notes() {
        assert_eq!(latest_limit_note(&tail(&[&note("n1"), clear()])), None);
    }

    #[test]
    fn a_note_after_a_clearing_note_counts() {
        assert_eq!(
            latest_limit_note(&tail(&[&note("n1"), clear(), &note("n2")])),
            Some(id("n2"))
        );
    }

    #[test]
    fn a_wrap_up_tag_counts_whatever_the_text() {
        assert_eq!(latest_limit_note(tagged("n1", "wrap_up").as_bytes()), Some(id("n1")));
    }

    #[test]
    fn a_release_tag_clears_earlier_notes_whatever_the_text() {
        let release = tagged("c1", "release");
        assert_eq!(latest_limit_note(&tail(&[&tagged("n1", "wrap_up"), &release])), None);
        assert_eq!(latest_limit_note(&tail(&[&note("n1"), &release])), None);
        assert_eq!(
            latest_limit_note(&tail(&[&release, &tagged("n2", "wrap_up")])),
            Some(id("n2"))
        );
    }

    #[test]
    fn a_near_limit_tag_neither_counts_nor_clears() {
        let near = tagged("a1", "near_limit").replace("[Served text", "[Usage limit reached, nearly");
        assert_eq!(latest_limit_note(near.as_bytes()), None);
        assert_eq!(
            latest_limit_note(&tail(&[&tagged("n1", "wrap_up"), &near])),
            Some(id("n1"))
        );
    }

    #[test]
    fn a_near_limit_note_is_found_until_a_limit_or_a_release_follows_it() {
        let near = tagged("a1", "near_limit");
        assert_eq!(notes(near.as_bytes()).near_limit, Some(id("a1")));
        assert_eq!(notes(&tail(&[&near, &reply("ok")])).near_limit, Some(id("a1")));
        assert_eq!(notes(&tail(&[&near, &tagged("n1", "wrap_up")])).near_limit, None);
        assert_eq!(notes(&tail(&[&near, &tagged("r1", "release")])).near_limit, None);
        assert_eq!(
            notes(&tail(&[&tagged("a1", "near_limit"), &tagged("a2", "near_limit")])).near_limit,
            Some(id("a2"))
        );
        let not_meta = near.replace(r#""isMeta":true"#, r#""isMeta":false"#);
        assert_eq!(notes(not_meta.as_bytes()).near_limit, None);
    }

    #[test]
    fn the_tag_decides_over_the_text() {
        let wrap_up_with_clearing_text =
            tagged("n1", "wrap_up").replace("[Served text", "[Earlier usage-limit notes no longer apply");
        assert_eq!(latest_limit_note(wrap_up_with_clearing_text.as_bytes()), Some(id("n1")));
        let release_with_limit_text = tagged("c1", "release").replace("[Served text", "[Usage limit reached");
        assert_eq!(latest_limit_note(&tail(&[&note("n1"), &release_with_limit_text])), None);
    }

    #[test]
    fn an_unknown_tag_leaves_the_text_to_decide() {
        let unknown = tagged("n1", "something_new").replace("[Served text", "[Usage limit reached");
        assert_eq!(latest_limit_note(unknown.as_bytes()), Some(id("n1")));
        let odd = note("n2").replace(r#""isMeta":true"#, r#""isMeta":true,"usageLimitNote":7"#);
        assert_eq!(latest_limit_note(odd.as_bytes()), Some(id("n2")));
        assert_eq!(latest_limit_note(tagged("n3", "something_new").as_bytes()), None);
    }

    #[test]
    fn a_wrap_up_tag_on_an_entry_that_is_not_a_meta_user_entry_does_not_count() {
        let reply = tagged("n1", "wrap_up").replace(r#""type":"user""#, r#""type":"assistant""#);
        assert_eq!(latest_limit_note(reply.as_bytes()), None);
        let not_meta = tagged("n1", "wrap_up").replace(r#""isMeta":true"#, r#""isMeta":false"#);
        assert_eq!(latest_limit_note(not_meta.as_bytes()), None);
    }

    #[test]
    fn a_reply_that_quotes_the_note_does_not_count() {
        assert_eq!(
            latest_limit_note(reply("[Usage limit reached. Try later.]").as_bytes()),
            None
        );
        assert_eq!(
            latest_limit_note(reply(r#"\"usageLimitNote\":\"wrap_up\""#).as_bytes()),
            None
        );
    }

    #[test]
    fn a_note_that_is_not_meta_does_not_count() {
        let line = note("n1").replace(r#""isMeta":true"#, r#""isMeta":false"#);
        assert_eq!(latest_limit_note(line.as_bytes()), None);
        let line = note("n1").replace(r#""isMeta":true,"#, "");
        assert_eq!(latest_limit_note(line.as_bytes()), None);
    }

    #[test]
    fn a_note_from_another_entry_type_does_not_count() {
        let line = note("n1").replace(r#""type":"user""#, r#""type":"system""#);
        assert_eq!(latest_limit_note(line.as_bytes()), None);
    }

    #[test]
    fn text_that_only_mentions_the_note_later_does_not_count() {
        let line = note("n1").replace("[Usage limit reached", "Saw [Usage limit reached");
        assert_eq!(latest_limit_note(line.as_bytes()), None);
    }

    #[test]
    fn a_cut_first_line_is_skipped() {
        let first = note("n0");
        let cut = &first[first.len() / 2..];
        assert_eq!(latest_limit_note(&tail(&[cut, &reply("ok")])), None);
        assert_eq!(latest_limit_note(&tail(&[cut, &note("n1")])), Some(id("n1")));
    }

    #[test]
    fn a_tail_cut_inside_a_multibyte_character_still_parses() {
        let mut bytes = "é".as_bytes()[1..].to_vec();
        bytes.extend_from_slice(b"\n");
        bytes.extend_from_slice(note("n1").as_bytes());
        assert_eq!(latest_limit_note(&bytes), Some(id("n1")));
    }

    #[test]
    fn an_empty_tail_has_no_note() {
        assert_eq!(latest_limit_note(b""), None);
    }

    /// What Claude Code 2.1.326 and later records when a change of login stops its own continue.
    fn login_changed(at: &str) -> String {
        format!(
            r#"{{"type":"system","subtype":"informational","level":"warning","content":"Automatic continue stopped · your login changed or ended · send a prompt to continue","isMeta":false,"uuid":"s9","timestamp":"{at}"}}"#
        )
    }

    const PROMPT: &str = r#"{"type":"user","uuid":"p","message":{"role":"user","content":"keep going"}}"#;
    const TOOL_RESULT_ENTRY: &str = r#"{"type":"user","uuid":"t","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"ok"}]}}"#;
    const API_ERROR: &str = r#"{"type":"assistant","uuid":"e","isApiErrorMessage":true,"error":"rate_limit","message":{"role":"assistant","content":[{"type":"text","text":"You've hit your limit"}]}}"#;
    const THINKING: &str =
        r#"{"type":"assistant","parentUuid":"u1","message":{"content":[{"type":"thinking","thinking":"…"}]}}"#;

    fn system(subtype: &str) -> String {
        format!(r#"{{"type":"system","subtype":"{subtype}","isMeta":false}}"#)
    }

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn the_login_change_entry_is_found_by_its_timestamp() {
        let added = tail(&[&reply("ok"), &login_changed("2026-11-20T18:53:46.120Z")]);
        assert_eq!(login_changed_at(&added), Some(at("2026-11-20T18:53:46.120Z")));
    }

    #[test]
    fn the_latest_login_change_entry_wins() {
        let added = tail(&[
            &login_changed("2026-11-20T18:53:46Z"),
            &login_changed("2026-11-20T18:55:00Z"),
        ]);
        assert_eq!(login_changed_at(&added), Some(at("2026-11-20T18:55:00Z")));
    }

    #[test]
    fn only_a_system_entry_records_a_login_change() {
        let quoted = reply("Automatic continue stopped · your login changed or ended");
        assert_eq!(login_changed_at(quoted.as_bytes()), None);
        let as_user = login_changed("2026-11-20T18:53:46Z").replace(r#""type":"system""#, r#""type":"user""#);
        assert_eq!(login_changed_at(as_user.as_bytes()), None);
        let undated = login_changed("x").replace(r#","timestamp":"x""#, "");
        assert_eq!(login_changed_at(undated.as_bytes()), None);
        assert_eq!(login_changed_at(b""), None);
    }

    #[test]
    fn a_prompt_followed_by_a_reply_is_a_turn_skipping_a_cut_first_line() {
        let added = tail(&[r#"ser","content":"cut"#, PROMPT, &reply("Continuing.")]);
        assert!(ran_turn(&added, HookEvent::Stop));
        assert!(ran_turn(&added, HookEvent::StopFailure));
    }

    #[test]
    fn a_tool_result_does_not_start_a_turn() {
        let added = tail(&[TOOL_RESULT_ENTRY, &reply("Done."), &system("turn_duration")]);
        assert!(!ran_turn(&added, HookEvent::Stop));
    }

    #[test]
    fn a_turn_whose_latest_reply_is_an_api_error_did_not_run() {
        let added = tail(&[PROMPT, &reply("Continuing."), API_ERROR]);
        assert!(!ran_turn(&added, HookEvent::Stop));
        assert!(!ran_turn(&added, HookEvent::StopFailure));
    }

    #[test]
    fn after_a_failure_any_reply_since_counts() {
        assert!(ran_turn(reply("Continuing.").as_bytes(), HookEvent::StopFailure));
        assert!(!ran_turn(API_ERROR.as_bytes(), HookEvent::StopFailure));
        assert!(!ran_turn(system("turn_duration").as_bytes(), HookEvent::StopFailure));
    }

    #[test]
    fn a_large_tool_result_after_the_reply_still_counts_after_a_failure() {
        let big = TOOL_RESULT_ENTRY.replace(r#""content":"ok""#, &format!(r#""content":"{}""#, "x".repeat(300_000)));
        let tool_use = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read"}]}}"#;
        assert!(ran_turn(&tail(&[tool_use, &big]), HookEvent::StopFailure));
    }

    #[test]
    fn a_turn_ends_own_late_replies_are_no_new_turn() {
        // A wrapped-up turn's reply reached the transcript after its Stop hook started, then Claude Code's own
        // system lines; no prompt, no new turn.
        let added = tail(&[
            THINKING,
            &reply("Wrapping up."),
            &system("stop_hook_summary"),
            r#"{"type":"system","subtype":"informational","content":"Usage limit reached · set to continue automatically at 4:50pm"}"#,
            &system("turn_duration"),
        ]);
        assert!(!ran_turn(&added, HookEvent::Stop));
    }

    #[test]
    fn claude_codes_own_continue_after_a_limit_reset_starts_a_turn() {
        // The shape Claude Code 2.1.310 wrote: an informational line, a meta user entry from the automatic
        // continue, bookkeeping lines with no uuid, then the reply.
        let reset = r#"{"type":"system","subtype":"informational","content":"Usage limit reset · continuing automatically","isMeta":false,"uuid":"s1"}"#;
        let continued = r#"{"type":"user","uuid":"c1","parentUuid":"s1","isMeta":true,"promptSource":"system","turnOrigin":"auto_continuation","origin":{"kind":"auto-continuation"},"message":{"role":"user","content":"Your claude.ai usage limit has reset. Continue the task you were working on when the limit was reached; do not repeat work that is already complete."}}"#;
        let thought = r#"{"type":"assistant","uuid":"a1","parentUuid":"c1","message":{"role":"assistant","content":[{"type":"thinking","thinking":""}]}}"#;
        let added = tail(&[
            reset,
            continued,
            r#"{"type":"api-request"}"#,
            r#"{"type":"last-prompt"}"#,
            thought,
        ]);
        assert!(ran_turn(&added, HookEvent::Stop));
    }

    #[test]
    fn a_prompt_with_no_reply_yet_is_no_turn() {
        assert!(!ran_turn(PROMPT.as_bytes(), HookEvent::Stop));
        assert!(!ran_turn(b"", HookEvent::Stop));
    }
}
